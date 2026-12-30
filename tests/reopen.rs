//! Одно время решения для P4, P5, P6 и P7. Никаких сетевых источников.
use alladin::{
    archive::{
        market::{
            refresh::{Finam, Gate},
            *,
        },
        Result,
    },
    context::{Journal, Profile},
    episodes::{Manual, Settings},
    frames::Frame,
    plan::{Node, Plan},
    portfolio::Portfolio,
    research::{meta::Publication, Protocol},
    risk::paths,
};
use rusqlite::Connection;

const KEY: &str = "SIM.REOPEN";
const DAY: i64 = 86_400;
const STEP: i64 = 300;
const RUB: i64 = 1_000_000;
const DECISION: i64 = 3 * DAY + 31 * STEP;
const DUE: i64 = DECISION + 12 * STEP;

fn protocol() -> Protocol {
    Protocol {
        key: KEY.into(),
        settings: Settings {
            automatic: false,
            periods: vec![],
            manual: vec![Manual {
                id: "S".into(),
                revision: 1,
                entered: 0,
                low: 99 * RUB,
                high: 100 * RUB,
            }],
            ..Settings::default()
        },
        calibration: DAY,
        holdout: 3 * DAY,
        end: 4 * DAY,
    }
}

fn feed(reverse: bool) -> (Series, Calendar, Vec<Revision<Candle>>) {
    let series = Series {
        source: "SIM".into(),
        venue: "OFFLINE".into(),
        instrument: KEY.into(),
        mode: "REG".into(),
        period_seconds: STEP,
        currency: "RUB".into(),
        calendar: "UTC".into(),
        adjustment: Adjustment::Raw,
    };
    let mut windows = vec![];
    let mut rows = vec![];
    for day in 0..4 {
        for slot in 0..43 {
            let start = day * DAY + slot * STEP;
            let end = start + STEP;
            windows.push(Window {
                start,
                end,
                tick_micros: 10_000,
                units_per_base: 1,
            });
            let last = if day == 3 && reverse { 73 - slot } else { slot };
            let price = match slot {
                0..=11 => 180,
                12..=23 => 150,
                24..=29 => 112,
                30 => 100,
                _ if day == 3 => 100 + last - 36,
                _ => 100 + (day - 1) * 3,
            } * RUB;
            let open = if slot == 31 { 100 * RUB } else { price };
            rows.push(Revision {
                rev: 1,
                confirmed: Some(end),
                received: end,
                data: Candle {
                    start,
                    end,
                    quote: Some(Quote {
                        ohlc: [open, price.max(open), price.min(open), price],
                        volume: 1,
                    }),
                },
            });
        }
    }
    let mut correction = rows[1].clone();
    correction.received = DUE + 60;
    correction.rev = 2;
    correction.data.quote.as_mut().unwrap().ohlc = [179 * RUB; 4];
    rows.push(correction);
    (
        series,
        Calendar {
            rev: 1,
            confirmed: Some(0),
            received: 0,
            data: windows,
        },
        rows,
    )
}

fn forecasts(db: &mut Market, p: &Protocol, batch: i64) -> Result<Vec<Publication>> {
    db.research(p, batch)?;
    db.meta(
        p,
        batch,
        &Profile {
            primary: KEY.into(),
            external: "SECOND".into(),
            source: "SIM.EVENT".into(),
            max_age: STEP,
            lag: 0,
        },
        &Journal::default(),
        0,
    )
}

fn exercise(reverse: bool) -> Result<(Publication, Vec<Publication>)> {
    let file = std::env::temp_dir().join(format!(
        "alladin-reopen-{}-{reverse}.db",
        std::process::id()
    ));
    let (series, cal, rows) = feed(reverse);
    let p = protocol();
    let plan = Plan {
        version: 1,
        nodes: vec![
            Node::Bars {
                id: "m5".into(),
                key: KEY.into(),
                currency: "RUB".into(),
                frame: Frame::Native,
            },
            Node::Ema {
                id: "ema".into(),
                input: "m5".into(),
                currency: "RUB".into(),
                period: 21,
            },
        ],
    };
    let mut db = Market::open(&file)?;
    // Временная таблица стенда. Не изменяет схему приложения.
    let ledger = Connection::open(&file)?;
    ledger.execute_batch("CREATE TABLE fixture(json TEXT)")?;
    let json = serde_json::json!({"schema":1,"revision":1,"observed_at":0,"available_at":0,
        "base":"RUB","balances":[{"currency":"RUB","cash_minor":50000,"fx_ppm":1000000,
        "positions":[{"instrument":KEY,"lots":1,"units_per_lot":1,"price_minor":10000,
                      "buy_fee_per_lot_minor":1,"sell_fee_per_lot_minor":2}]}]});
    ledger.execute("INSERT INTO fixture VALUES(?)", [json.to_string()])?;
    drop(ledger);
    let mut reference = Market::open(":memory:")?;
    let mut cut = 0;
    let mut frozen = None;
    let mut origin = None;
    let gate = Gate::default();
    for at in [
        31 * STEP,
        43 * STEP,
        DAY + 31 * STEP,
        DAY + 43 * STEP,
        2 * DAY + 31 * STEP,
        2 * DAY + 43 * STEP,
        3 * DAY + 12 * STEP,
        DECISION,
        DUE,
        DUE + 60,
    ] {
        let mut sim = Finam::new(&series, &cal, &rows);
        let run = db.refresh(&mut sim, at, &plan, &gate.begin().unwrap())?;
        let batch = run.snapshot.batch;
        // Независимое заполнение без использования результата планирования P4.
        let available: Vec<_> = rows.iter().filter(|r| r.received <= at).cloned().collect();
        assert_eq!(
            reference.sync(
                at,
                &[Packet {
                    key: KEY,
                    series: &series,
                    calendar: Some(&cal),
                    observations: &available
                }]
            )?,
            batch
        );
        assert_eq!(reference.evaluate(&plan, batch)?, run.snapshot);
        let (study, steps) = db.resume_study(KEY, Frame::Native, batch, &p.settings)?;
        assert_eq!(
            reference.study(KEY, Frame::Native, batch, &p.settings)?,
            study
        );
        let reports = forecasts(&mut db, &p, batch)?;
        assert_eq!(db.as_of(at)?, Some(batch));
        if at == 3 * DAY + 12 * STEP {
            gate.close();
            drop(db);
            assert!(gate.begin().is_none());
            db = Market::open(&file)?;
            assert_eq!(db.current()?, Some(run.snapshot.clone()));
            gate.open();
        } else if at == DECISION {
            assert_eq!((run.steps["ema"], steps), (19, 19));
            assert_eq!(reports.len(), 4);
            let row = reports.last().unwrap();
            assert_eq!((row.batch, row.decision, row.due), (batch, at, DUE));
            assert!(row.fact.is_none() && row.evidence.hour_slope < 0);
            assert!(row
                .targets
                .iter()
                .all(|t| t.published.is_none() && t.reason.is_some()));
            let saved: String =
                Connection::open(&file)?.query_row("SELECT json FROM fixture", [], |r| r.get(0))?;
            let portfolio: Portfolio = serde_json::from_str(&saved)?;
            let risk = paths::Plan {
                batch: Some(batch),
                instrument: KEY.into(),
                decision: at,
                due: row.due,
                lots: 2,
                ..Default::default()
            };
            let cases = paths::history(&db, &p, batch, &portfolio)?;
            assert_eq!(cases.len(), 3);
            assert!(cases.iter().all(|c| c.origin.unwrap().fact_batch < batch));
            let x = paths::compare(&portfolio, &risk, &cases).unwrap();
            assert_eq!(
                [x.hold.stats.es95, x.long.stats.es95, x.short.stats.es95],
                [300, 601, 606]
            );
            cut = batch;
            origin = Some((portfolio, risk, x));
            frozen = Some(reports.clone());
        } else if at >= DUE {
            let (portfolio, risk, x) = origin.as_ref().unwrap();
            assert_eq!(reports.last().unwrap().fact.as_ref().unwrap().known, DUE);
            assert_eq!(db.meta_journal(&p, cut)?, *frozen.as_ref().unwrap());
            assert_eq!(
                paths::compare(portfolio, risk, &paths::history(&db, &p, cut, portfolio)?).unwrap(),
                *x
            );
        }
    }
    let last = db.current()?.unwrap().batch;
    let published = forecasts(&mut db, &p, last)?;
    assert_eq!(forecasts(&mut reference, &p, last)?, published);
    let (portfolio, risk, x) = origin.unwrap();
    let cases = paths::history(&reference, &p, cut, &portfolio)?;
    assert_eq!(paths::compare(&portfolio, &risk, &cases).unwrap(), x);
    let mut verified = published.last().unwrap().clone();
    assert!(verified.fact.take().is_some());
    assert_eq!(&verified, frozen.as_ref().unwrap().last().unwrap());
    assert_eq!(
        db.replay(KEY, last)?.slots[1].adjusted.unwrap().close,
        179 * RUB
    );
    assert_eq!(
        db.replay(KEY, cut)?.slots[1].adjusted.unwrap().close,
        180 * RUB
    );
    drop(db);
    std::fs::remove_file(file)?;
    Ok((frozen.unwrap().pop().unwrap(), published))
}

#[test]
fn reopen_forecast_compare_mature_and_correct() -> Result<()> {
    let (before, after) = exercise(false)?;
    let (permuted, other) = exercise(true)?;
    assert_eq!(before, permuted);
    assert_ne!(after.last().unwrap().fact, other.last().unwrap().fact);
    Ok(())
}
