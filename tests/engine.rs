use alladin::{
    archive::{market::*, Result},
    engine::Value,
    plan::Plan,
};
use rusqlite::Connection;
use serde_json::json;
use std::path::PathBuf;

fn file(case: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "alladin-p3-{case}-{}-{nanos}.db",
        std::process::id()
    ))
}

fn plan(version: u64, period: u32) -> Plan {
    serde_json::from_value(json!({"version":version,"nodes":[
        {"kind":"bars","id":"m5","key":"DEMO.M5","currency":"RUB","frame":"native"},
        {"kind":"ema","id":"fast","input":"m5","period":2,"currency":"RUB"},
        {"kind":"ema","id":"slow","input":"m5","period":period,"currency":"RUB"},
        {"kind":"difference","id":"spread","left":"fast","right":"slow","currency":"RUB"}
    ]}))
    .unwrap()
}

fn ingest(m: &mut Market, first: i64, end: i64, rev: i64, at: i64) -> Result<i64> {
    let series = Series {
        source: "TEST".into(),
        venue: "T".into(),
        instrument: "DEMO".into(),
        mode: "REG".into(),
        currency: "RUB".into(),
        calendar: "UTC".into(),
        period_seconds: 300,
        adjustment: Adjustment::Raw,
    };
    let window = |i: i64| Window {
        start: 300 * i,
        end: 300 * (i + 1),
        tick_micros: 1,
        units_per_base: 1,
    };
    let cal = Revision {
        rev: 1,
        confirmed: Some(0),
        received: 0,
        data: (0..20).map(window).collect(),
    };
    let quotes: Vec<_> = (first..end)
        .map(|i| {
            let w = window(i);
            Revision {
                rev,
                confirmed: Some(w.end),
                received: at,
                data: Candle {
                    start: w.start,
                    end: w.end,
                    quote: Some(Quote {
                        ohlc: [(i + rev) * 1_000_000; 4],
                        volume: 1,
                    }),
                },
            }
        })
        .collect();
    m.sync(
        at,
        &[Packet {
            key: "DEMO.M5",
            series: &series,
            calendar: (first == 0).then_some(&cal),
            observations: &quotes,
        }],
    )
}

#[test]
fn restart_partial_repair_and_replay_of_previous_cut() -> Result<()> {
    let path = file("resume");
    let cfg = plan(1, 4);
    let mut m = Market::open(&path)?;
    assert_eq!(m.current()?, None);
    let a = ingest(&mut m, 0, 3, 1, 900)?;
    let first = m.activate(&cfg, a)?;
    assert_eq!(first.steps["fast"], 3);
    assert_eq!(
        first.snapshot.outputs["fast"].value,
        Value::Ready(2_500_000_000_000)
    );
    assert_eq!(
        first.snapshot.outputs["slow"].value,
        Value::Warmup { bars: 3, period: 4 }
    );
    assert_eq!(
        first.snapshot.outputs["spread"].value,
        Value::Blocked("slow".into())
    );
    drop(m);
    let mut m = Market::open(&path)?;
    assert_eq!(m.current()?, Some(first.snapshot));
    let b = ingest(&mut m, 3, 6, 1, 1800)?;
    let second = m.run(b)?;
    assert_eq!(second.slots_read, 3);
    assert_eq!(second.steps["slow"], 3);
    assert_eq!(
        second.snapshot.outputs["spread"].value,
        Value::Ready(1_000_000_000_000)
    );
    assert_eq!(second.snapshot, m.evaluate(&cfg, b)?);
    let c = ingest(&mut m, 4, 5, 2, 1900)?;
    let updated = m.run(c)?;
    // Нельзя продолжить с 6-й свечи. Срез после 3-й пригоден.
    assert_eq!((updated.slots_read, updated.steps["fast"]), (3, 3));
    assert_ne!(
        second.snapshot.outputs["fast"],
        updated.snapshot.outputs["fast"]
    );
    assert_eq!(updated.snapshot, m.evaluate(&cfg, c)?);
    assert_eq!(second.snapshot, m.evaluate(&cfg, b)?);
    assert!(m.run(b).is_err());
    let repeat = m.run(c)?;
    assert_eq!(repeat.slots_read, 0);
    assert!(repeat.steps.values().all(|&n| n == 0));
    assert_eq!(m.current()?, Some(updated.snapshot));
    drop(m);
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn atomic_plan_swap_rejects_bad_wiring_and_rolls_back_on_latest_data() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let cut = ingest(&mut m, 0, 6, 1, 1800)?;
    let one = plan(1, 4);
    let initial = m.activate(&one, cut)?.snapshot;
    assert!(m.rollback(cut).is_err());
    assert!(m.activate(&plan(1, 5), cut).is_err());
    for (node, field, value) in [
        (1, "input", json!("slow")),
        (1, "currency", json!("USD")),
        (2, "id", json!("fast")),
        (3, "left", json!("spread")),
        (0, "key", json!("UNKNOWN")),
        (
            0,
            "frame",
            json!({"fixed":{"seconds":150,"anchor":0,"partial":"keep"}}),
        ),
    ] {
        let mut cfg = serde_json::to_value(plan(2, 5))?;
        cfg["nodes"][node][field] = value;
        assert!(m.activate(&serde_json::from_value(cfg)?, cut).is_err());
        assert_eq!(m.current()?.as_ref(), Some(&initial));
    }
    let mut wrong = serde_json::to_value(plan(2, 5))?;
    for n in wrong["nodes"].as_array_mut().unwrap() {
        n["currency"] = json!("USD");
    }
    assert!(m.activate(&serde_json::from_value(wrong)?, cut).is_err());
    assert_eq!(m.run(cut)?.snapshot, initial);
    let two = plan(2, 5);
    let changed = m.activate(&two, cut)?;
    assert_eq!((changed.steps["fast"], changed.steps["slow"]), (0, 6));
    assert_eq!(changed.snapshot, m.evaluate(&two, cut)?);
    assert_eq!(m.activate(&two, cut)?.slots_read, 0);
    let next = ingest(&mut m, 6, 7, 1, 2100)?;
    assert_eq!(m.run(next)?.snapshot, m.evaluate(&two, next)?);
    let restored = m.rollback(next)?;
    assert_eq!((restored.steps["fast"], restored.steps["slow"]), (0, 1));
    assert_eq!(restored.snapshot, m.evaluate(&one, next)?);
    assert_eq!(m.rollback(next)?.snapshot, m.evaluate(&two, next)?);
    Ok(())
}

#[test]
fn failed_publish_leaves_no_partial_state_and_bad_cache_rebuilds() -> Result<()> {
    let path = file("failure");
    let cfg = plan(1, 4);
    let mut m = Market::open(&path)?;
    let cut = ingest(&mut m, 0, 5, 1, 1500)?;
    let initial = m.activate(&cfg, cut)?.snapshot;
    let sql = Connection::open(&path)?;
    sql.execute_batch(
        "CREATE TRIGGER fail BEFORE INSERT ON active_plan
                       BEGIN SELECT RAISE(ABORT,'simulated write failure'); END;",
    )?;
    let next = ingest(&mut m, 5, 7, 1, 2100)?;
    assert!(m.activate(&plan(2, 6), next).is_err());
    drop(m);
    let mut m = Market::open(&path)?;
    assert_eq!(m.current()?, Some(initial));
    for table in ["plans", "ema_points"] {
        let expected = if table == "plans" { 1 } else { 2 };
        assert_eq!(
            sql.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, usize>(0))?,
            expected
        );
    }
    sql.execute_batch("DROP TRIGGER fail; UPDATE ema_points SET state='broken';")?;
    let run = m.run(next)?;
    assert_eq!((run.slots_read, run.steps["fast"]), (7, 7));
    assert_eq!(run.snapshot, m.evaluate(&cfg, next)?);
    assert_eq!(m.run(next)?.slots_read, 0);
    for corrupt in ["json_set(state,'$.ema.value',100)", "X'FF'"] {
        sql.execute_batch(&format!(
            "UPDATE ema_points SET state={corrupt} WHERE batch=2"
        ))?;
        let repaired = m.run(next)?;
        assert_eq!(repaired.snapshot, run.snapshot);
        assert_eq!(repaired.slots_read, 7);
    }
    drop(sql);
    drop(m);
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn same_grid_and_late_superseded_revision_need_no_steps() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    ingest(&mut m, 0, 12, 1, 3600)?;
    let cut = ingest(&mut m, 2, 3, 3, 3700)?;
    let mut cfg: serde_json::Value = serde_json::from_str(include_str!("../fixtures/plan.json"))?;
    let original: Plan = serde_json::from_value(cfg.clone())?;
    m.activate(&original, cut)?;
    let late = ingest(&mut m, 2, 3, 2, 3800)?;
    let same = m.run(late)?;
    assert_eq!(same.snapshot, m.evaluate(&original, late)?);
    assert_eq!(same.slots_read, 0);
    cfg["version"] = json!(2);
    cfg["nodes"][0]["frame"]["fixed"]["anchor"] = json!(3600);
    let aligned = serde_json::from_value(cfg)?;
    let renamed = m.activate(&aligned, late)?;
    assert_eq!(renamed.snapshot, m.evaluate(&aligned, late)?);
    assert_eq!(renamed.slots_read, 0);
    assert_eq!(renamed.snapshot.outputs, same.snapshot.outputs);
    assert!(m.evaluate(&plan(u64::MAX, 4), late).is_err());
    Ok(())
}
