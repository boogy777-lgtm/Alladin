use alladin::archive::{market::*, Result};
use alladin::engine::Value::{Blocked, Gap, Ready};
use alladin::plan::Plan;

const H: i64 = 3600;
const M5: i64 = 300;

fn source(
    id: &str,
    start: i64,
    step: i64,
    n: i64,
    price: i64,
) -> (Series, Calendar, Vec<Revision<Candle>>) {
    let series = Series {
        source: "SIM".into(),
        venue: "S".into(),
        instrument: id.into(),
        mode: "REG".into(),
        period_seconds: step,
        currency: "RUB".into(),
        calendar: "UTC".into(),
        adjustment: Adjustment::ForwardSplit,
    };
    let calendar = Calendar {
        rev: 1,
        confirmed: Some(0),
        received: 0,
        data: (0..n)
            .map(|i| Window {
                start: start + i * step,
                end: start + (i + 1) * step,
                tick_micros: 1,
                units_per_base: 1,
            })
            .collect(),
    };
    let rows = calendar
        .data
        .iter()
        .map(|w| Revision {
            rev: 1,
            confirmed: Some(w.end),
            received: w.end,
            data: Candle {
                start: w.start,
                end: w.end,
                quote: Some(Quote {
                    ohlc: [price; 4],
                    volume: 1,
                }),
            },
        })
        .collect();
    (series, calendar, rows)
}

fn packet<'a>(
    series: &'a Series,
    calendar: Option<&'a Calendar>,
    observations: &'a [Revision<Candle>],
) -> Packet<'a> {
    Packet {
        key: &series.instrument,
        series,
        calendar,
        observations,
    }
}

#[test]
fn two_instruments_share_one_cut_without_looking_ahead() -> Result<()> {
    let mut db = Market::open(":memory:")?;
    let plan: Plan = serde_json::from_str(
        r#"{"version":1,"nodes":[
        {"kind":"difference","id":"spread","left":"fast","right":"hour","currency":"RUB"},
        {"kind":"bars","id":"m5","key":"A","currency":"RUB","frame":"native"},
        {"kind":"bars","id":"h1","key":"B","currency":"RUB","frame":"native"},
        {"kind":"ema","id":"fast","input":"m5","currency":"RUB","period":3},
        {"kind":"ema","id":"hour","input":"h1","currency":"RUB","period":1}
    ]}"#,
    )?;
    let (a, cal_a, mut m5) = source("A", 10 * H, M5, 12, 120);
    let (b, mut cal_b, mut h1) = source("B", 9 * H, H, 2, 100);
    let late = 11 * H + 420;
    h1[1].confirmed = Some(11 * H + 120);
    h1[1].received = late;
    h1[1].data.quote.as_mut().unwrap().ohlc = [103; 4];

    // В 10:35 у B доступен только предыдущий час.
    let first = db.sync(
        10 * H + 7 * M5,
        &[
            packet(&a, Some(&cal_a), &m5[..7]),
            packet(&b, Some(&cal_b), &h1[..1]),
        ],
    )?;
    let spread = |micros: i128| Ready(micros * 1_000_000);
    let early = db.activate(&plan, first)?.snapshot;
    assert_eq!(early, db.evaluate(&plan, first)?);
    assert_eq!(early.outputs["hour"].closed, Some(10 * H));
    assert_eq!(early.outputs["spread"].value, spread(20));

    let mut check = |decision, p: Packet<'_>, steps, expected| -> Result<_> {
        let batch = db.sync(decision, &[p])?;
        let run = db.run(batch)?;
        assert_eq!(run.snapshot, db.evaluate(&plan, batch)?);
        assert_eq!((run.steps["fast"], run.steps["hour"]), steps);
        assert_eq!(run.snapshot.outputs["spread"].value, expected);
        Ok(run.snapshot)
    };
    let gap = check(
        11 * H,
        packet(&a, None, &m5[7..]),
        (5, 0),
        Blocked("hour".into()),
    )?;
    assert_eq!(gap.outputs["hour"].value, Gap { start: 10 * H });
    assert_eq!(gap.outputs["hour"].known, Some(11 * H));
    assert_eq!(gap.outputs["spread"].known, Some(11 * H));
    let ready = check(late, packet(&b, None, &h1[1..]), (0, 1), spread(17))?;
    assert_eq!(ready.outputs["spread"].known, Some(late));

    m5[11].rev = 2;
    m5[11].received = late + 1;
    m5[11].data.quote.as_mut().unwrap().ohlc = [126; 4];
    check(late + 1, packet(&a, None, &m5[11..]), (5, 0), spread(20))?;
    let original = m5[9].data.quote.take();
    m5[9].rev = 2;
    m5[9].received = late + 2;
    let withdrawn = check(
        late + 2,
        packet(&a, None, &m5[9..10]),
        (2, 0),
        Blocked("fast".into()),
    )?;
    assert_eq!(
        withdrawn.outputs["fast"].value,
        Gap {
            start: m5[9].data.start
        }
    );
    assert_eq!(withdrawn.outputs["fast"].known, Some(late + 2));
    assert_eq!(withdrawn.outputs["spread"].known, Some(late + 2));
    m5[9].data.quote = original;
    m5[9].rev = 3;
    m5[9].received = late + 3;
    check(late + 3, packet(&a, None, &m5[9..10]), (3, 0), spread(20))?;

    cal_b.rev = 2;
    cal_b.received = late + 4;
    cal_b.data[1].units_per_base = 2;
    let revised = check(late + 4, packet(&b, Some(&cal_b), &[]), (0, 2), spread(-83))?;
    assert_eq!(revised.calendars["B"], 2);
    assert_eq!(revised.outputs["spread"].known, Some(late + 4));
    for old in [early, gap, ready, withdrawn] {
        assert_eq!(db.evaluate(&plan, old.batch)?, old);
    }
    Ok(())
}

#[test]
fn m45_partitions_match_full_replay_at_each_cut() -> Result<()> {
    let plan: Plan = serde_json::from_str(
        r#"{"version":1,"nodes":[
        {"kind":"bars","id":"all","key":"X","currency":"RUB","frame":{"fixed":{"seconds":2700,"anchor":600,"partial":"keep"}}},
        {"kind":"bars","id":"whole","key":"X","currency":"RUB","frame":{"fixed":{"seconds":2700,"anchor":600,"partial":"drop"}}},
        {"kind":"ema","id":"keep","input":"all","currency":"RUB","period":3},
        {"kind":"ema","id":"drop","input":"whole","currency":"RUB","period":3}
    ]}"#,
    )?;
    let (series, calendar, mut rows) = source("X", 0, M5, 35, 100);
    for (i, r) in rows.iter_mut().enumerate() {
        r.data.quote.as_mut().unwrap().ohlc = [100 + i as i64; 4];
    }
    for width in [1, 4, 9, 13, 35] {
        let mut db = Market::open(":memory:")?;
        let mut calls = (0, 0);
        for (i, chunk) in rows.chunks(width).enumerate() {
            let p = packet(&series, (i == 0).then_some(&calendar), chunk);
            let batch = db.sync(chunk.last().unwrap().received, &[p])?;
            let run = if i == 0 {
                db.activate(&plan, batch)?
            } else {
                db.run(batch)?
            };
            assert_eq!(run.snapshot, db.evaluate(&plan, batch)?);
            calls.0 += run.steps["keep"];
            calls.1 += run.steps["drop"];
        }
        // Группы содержат 2, 9, 9, 9 и 6 исходных свечей.
        assert_eq!(calls, (5, 3));
        // Закрытия 101, 110, 119, 128, 134 для Keep и 110, 119, 128 для Drop.
        let outputs = db.current()?.unwrap().outputs;
        assert_eq!(outputs["keep"].value, Ready(126_500_000));
        assert_eq!(outputs["drop"].value, Ready(119_000_000));
    }
    Ok(())
}

#[test]
fn different_adjustments_cannot_be_subtracted_even_in_one_currency() -> Result<()> {
    let (a, cal_a, a_rows) = source("A", 0, M5, 1, 200);
    let (mut b, cal_b, b_rows) = source("B", 0, M5, 1, 100);
    b.adjustment = Adjustment::Raw;
    let mut db = Market::open(":memory:")?;
    let cut = db.sync(
        M5,
        &[
            packet(&a, Some(&cal_a), &a_rows),
            packet(&b, Some(&cal_b), &b_rows),
        ],
    )?;
    let p: Plan = serde_json::from_str(
        r#"{"version":1,"nodes":[
        {"kind":"bars","id":"a","key":"A","currency":"RUB","frame":"native"},
        {"kind":"bars","id":"b","key":"B","currency":"RUB","frame":"native"},
        {"kind":"ema","id":"x","input":"a","currency":"RUB","period":1},
        {"kind":"ema","id":"y","input":"b","currency":"RUB","period":1},
        {"kind":"difference","id":"d","left":"x","right":"y","currency":"RUB"}
    ]}"#,
    )?;
    assert!(db
        .activate(&p, cut)
        .unwrap_err()
        .to_string()
        .contains("adjustments"));
    assert_eq!(db.current()?, None);
    Ok(())
}

#[test]
fn calendar_grids_and_their_fixed_aliases_share_an_identity() {
    use alladin::{
        frames::{Frame, Partial},
        plan::Node,
    };
    for (frame, seconds, anchor) in [(Frame::Day, 86400, 0), (Frame::Week, 604800, -259200)] {
        let bars = |id: &str, frame| Node::Bars {
            id: id.into(),
            key: "S".into(),
            currency: "RUB".into(),
            frame,
        };
        let fixed = Frame::Fixed {
            seconds,
            anchor,
            partial: Partial::Keep,
        };
        let p = Plan {
            version: 1,
            nodes: vec![bars("first", frame), bars("second", fixed)],
        };
        assert!(p.order().unwrap_err().contains("duplicate"));
    }
}

#[test]
fn signed_ema_matches_nearest_weighted_price() -> Result<()> {
    use alladin::analysis::Ema;
    let mut seed = 42u64;
    let mut rnd = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        seed >> 32
    };
    // Эталон выбирает ближайшее из двух соседних целых к взвешенной цене.
    // При одинаковом расстоянии направление задаёт приращение к прежней EMA.
    for period in 1u32..=257 {
        let mut block = Ema::default();
        let mut sum: i128 = 0;
        let mut expected = None;
        for i in 1..=1024u32 {
            let p = (rnd() << 32 | rnd()) as i64;
            let price = i128::from(p) * 1000000;
            if i <= period {
                sum += price;
                if i == period {
                    expected = Some(sum / i128::from(period));
                }
            } else {
                let prev = expected.unwrap();
                let d = i128::from(period) + 1;
                let n = prev * (d - 2) + 2 * price;
                let lo = n.div_euclid(d);
                let hi = lo + 1;
                let low_err = n - lo * d;
                let high_err = hi * d - n;
                expected = Some(
                    if low_err < high_err || (low_err == high_err && price < prev) {
                        lo
                    } else {
                        hi
                    },
                );
            }
            block.push(period, p)?;
            assert_eq!(block.value(), expected);
        }
    }

    Ok(())
}
