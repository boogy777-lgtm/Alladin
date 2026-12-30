//! cargo run --locked --example p3 [-- fixtures/plan.json]
use alladin::{
    archive::{market::*, Result},
    engine::{Snapshot, Value},
    frames::{Frame, Partial},
    plan::{Node, Plan},
};
use std::collections::BTreeMap;

const PERIODS: [u32; 5] = [9, 21, 50, 100, 200];
const START: i64 = 1_577_836_800; // 01.01.2020 00:00 UTC, среда

const fn fixed(minutes: i64) -> Frame {
    Frame::Fixed {
        seconds: minutes * 60,
        anchor: 0,
        partial: Partial::Keep,
    }
}

// Число свечей задаём по расписанию независимо от агрегатора.
const FRAMES: [(&str, Frame, usize); 9] = [
    ("M5", Frame::Native, 16 * 261),
    ("M15", fixed(15), 8 * 261),
    ("M30", fixed(30), 6 * 261),
    ("H1", fixed(60), 5 * 261),
    ("H4", fixed(240), 4 * 261),
    ("H12", fixed(720), 3 * 261),
    ("D", Frame::Day, 2 * 261),
    ("W", Frame::Week, 261),
    ("MN", Frame::Month, 60),
];

fn plan() -> Plan {
    let mut nodes = Vec::new();
    for (name, frame, _) in FRAMES {
        nodes.push(Node::Bars {
            id: name.into(),
            key: "DEMO.M5".into(),
            currency: "RUB".into(),
            frame,
        });
        for period in PERIODS {
            nodes.push(Node::Ema {
                id: format!("{name}.{period}"),
                input: name.into(),
                currency: "RUB".into(),
                period,
            });
        }
    }
    Plan { version: 1, nodes }
}

fn history() -> (Calendar, Vec<Revision<Candle>>) {
    let mut windows = Vec::new();
    let mut rows = Vec::new();
    for week in 0..261 {
        // Среда 10:00–11:05, 12:00–12:05, 16:00–16:05 и четверг 10:00–10:05 UTC.
        for (hour, count) in [(10, 13), (12, 1), (16, 1), (24 + 10, 1)] {
            for i in 0..count {
                let start = START + week * 7 * 86400 + hour * 3600 + i * 300;
                let end = start + 300;
                let price = 100_000_000 + (rows.len() as i64 * 19 % 401) * 10_000;
                windows.push(Window {
                    start,
                    end,
                    tick_micros: 10_000,
                    units_per_base: 1,
                });
                rows.push(Revision {
                    rev: 1,
                    confirmed: Some(end),
                    received: end,
                    data: Candle {
                        start,
                        end,
                        quote: Some(Quote {
                            ohlc: [price; 4],
                            volume: 1,
                        }),
                    },
                });
            }
        }
    }
    (
        Revision {
            rev: 1,
            confirmed: Some(START),
            received: START,
            data: windows,
        },
        rows,
    )
}

fn run(plan: &Plan) -> Result<(Snapshot, BTreeMap<String, usize>)> {
    let mut db = Market::open(":memory:")?;
    let series = Series {
        source: "SYN".into(),
        venue: "TEST".into(),
        instrument: "DEMO".into(),
        mode: "REG".into(),
        currency: "RUB".into(),
        calendar: "P3.UTC".into(),
        period_seconds: 300,
        adjustment: Adjustment::Raw,
    };
    let (calendar, rows) = history();
    let mut totals = BTreeMap::<String, usize>::new();
    for (index, observations) in rows.chunks(rows.len() / 3).enumerate() {
        let packet = Packet {
            key: "DEMO.M5",
            series: &series,
            calendar: (index == 0).then_some(&calendar),
            observations,
        };
        let batch = db.sync(observations.last().unwrap().received, &[packet])?;
        let run = if index == 0 {
            db.activate(plan, batch)?
        } else {
            db.run(batch)?
        };
        assert_eq!(run.snapshot, db.evaluate(plan, batch)?);
        eprintln!(
            "Срез {batch} · исходных окон прочитано {} · шагов EMA {} · полный расчёт совпал",
            run.slots_read,
            run.steps.values().sum::<usize>()
        );
        for (id, steps) in run.steps {
            *totals.entry(id).or_default() += steps;
        }
    }
    Ok((db.current()?.ok_or("missing snapshot")?, totals))
}

fn matrix() -> Result<Snapshot> {
    let (snapshot, totals) = run(&plan())?;
    assert_eq!(snapshot.outputs.len(), 45);
    println!("Учебный ряд DEMO, цены в рублях. При прогреве показано число свечей и период.");
    println!("Ряд   Свечей       EMA9      EMA21      EMA50     EMA100     EMA200");
    for (name, _, count) in FRAMES {
        print!("{name:<4} {count:>7}");
        for period in PERIODS {
            let id = format!("{name}.{period}");
            assert_eq!(totals[&id], count, "{id}");
            let cell = match snapshot.outputs[&id].value {
                Value::Ready(price) if count >= period as usize => {
                    // Положительная цена примера, из 10⁻¹² рубля в 10⁻⁴.
                    let scaled = (price + 50_000_000) / 100_000_000;
                    format!("{},{:04}", scaled / 10_000, scaled % 10_000)
                }
                Value::Warmup { bars, period: n }
                    if bars == count as u64 && n == period && bars < u64::from(n) =>
                {
                    format!("{bars}/{n}")
                }
                ref unexpected => panic!("{id} {unexpected:?}"),
            };
            print!("{cell:>11}");
        }
        println!();
    }
    Ok(snapshot)
}

fn main() -> Result<()> {
    if let Some(path) = std::env::args_os().nth(1) {
        let custom: Plan = serde_json::from_slice(&std::fs::read(path)?)?;
        let (snapshot, _) = run(&custom)?;
        println!("{}", serde_json::to_string_pretty(&snapshot)?);
    } else {
        matrix()?;
    }
    Ok(())
}

#[test]
fn three_batches_match_full_replay_and_reference_prices() -> Result<()> {
    let snapshot = matrix()?;
    // Независимая сверка по календарю datetime и десятичной арифметике.
    // Значения в 10⁻¹² рубля. В строке MN готовы только три периода.
    #[rustfmt::skip]
    let reference: &[(&str, &[i128])] = &[
        ("M5",  &[102592910216071, 102213922057306, 102058653754122, 102023637362779, 102011616695079]),
        ("M15", &[102550306909957, 102256953480320, 102125427963498, 102073804726486, 102041477068407]),
        ("M30", &[102547106665978, 102236094387767, 102088588776297, 102044135989878, 102027655658220]),
        ("H1",  &[102544121731642, 102243240014098, 102115616661970, 102070921780373, 102046314711809]),
        ("H4",  &[102427420303608, 102187140361153, 102114734128349, 102079881971913, 102052227944842]),
        ("H12", &[102189795171470, 102043824233772, 102045332943931, 102044567484216, 102034458817494]),
        ("D",   &[101936368731186, 101960165904125, 102026687622389, 102032644682834, 102023411526159]),
        ("W",   &[101908832910083, 101989766651749, 102016768257914, 102013568407014, 102002471707403]),
        ("MN",  &[102738872063086, 102294032558565, 102131614200592]),
    ];
    for &(frame, prices) in reference {
        for (period, &price) in PERIODS.into_iter().zip(prices) {
            let id = format!("{frame}.{period}");
            assert_eq!(snapshot.outputs[&id].value, Value::Ready(price), "{id}");
        }
    }
    Ok(())
}
