use alladin::{
    archive::{market::*, Result},
    context::{Journal, Profile},
    episodes::{Manual, Settings},
    research::Protocol,
};
use serde_json::json;

pub const DAY: i64 = 86_400;
const FIRST: i64 = 120;
pub const DAYS: i64 = 216;
const STEP: i64 = 300;

fn prices(d: i64, slot: i64) -> [i64; 4] {
    let a = [102, 98, 100][((d + d / 13) % 3) as usize];
    match slot {
        0..=11 => [180; 4],
        12..=23 => [150; 4],
        24..=29 if d / 8 % 2 == 0 => [[125, 130, 110, 124, 108, 112][(slot - 24) as usize]; 4],
        24..=29 => [112 + (29 - slot) * 5; 4],
        30 => [100, 130, 100, 100],
        31 if d % 23 == 0 => [100, 110, 90, a],
        31 => match d / 4 % 3 {
            0 => [100, 110, 98, a],
            1 => [100, 102, 90, a],
            _ => [100, 102, 98, a],
        },
        32..=41 => [a; 4],
        42 => [a, 103, 97, [103, 97, 100][(d / 3 % 3) as usize]],
        _ => unreachable!(),
    }
}

fn feed(d: i64, decision: i64) -> serde_json::Value {
    json!({"source":"LOCAL","id":format!("n{d}"),"rev":1,"published":decision,"received":decision,
        "data":{"News":{"actual":if d/7%2==0 {-1} else {1},"expected":0,"until":decision+300}}})
}

pub fn sample(reverse: bool, days: i64) -> Result<(Market, Protocol, Profile, Journal, i64)> {
    let mut db = Market::open(":memory:")?;
    let series = |name: &str| Series {
        source: "SIM".into(),
        venue: "OFFLINE".into(),
        mode: "REG".into(),
        calendar: "UTC".into(),
        instrument: name.into(),
        currency: "RUB".into(),
        period_seconds: STEP,
        adjustment: Adjustment::Raw,
    };
    let p = Protocol {
        key: "META.TEST".into(),
        settings: Settings {
            automatic: false,
            periods: vec![],
            manual: (0..(days + 3) / 4)
                .map(|d| Manual {
                    id: "A".into(),
                    revision: d as u32 + 1,
                    entered: (FIRST + d * 4) * DAY,
                    low: 99,
                    high: 100,
                })
                .collect(),
            ..Settings::default()
        },
        calibration: 216 * DAY,
        holdout: 306 * DAY,
        end: 336 * DAY,
    };
    let profile = Profile {
        primary: p.key.clone(),
        external: "EXTERNAL".into(),
        source: "LOCAL".into(),
        max_age: STEP,
        lag: 0,
    };
    let calendar = Calendar {
        rev: 1,
        received: 0,
        confirmed: Some(0),
        data: (FIRST..FIRST + days)
            .flat_map(|d| (0..43).map(move |i| d * DAY + i * STEP))
            .map(|start| Window {
                start,
                end: start + STEP,
                tick_micros: 1,
                units_per_base: 1,
            })
            .collect(),
    };
    let mut news = vec![];
    for (index, session) in calendar.data.as_chunks::<43>().0.iter().enumerate() {
        let d = index as i64;
        news.push(feed(d, session[30].end));
        for windows in [&session[..31], &session[31..]] {
            let quotes = |external: bool| {
                windows
                    .iter()
                    .map(|w| {
                        let slot = w.start % DAY / STEP;
                        let close = if d / 5 % 2 == 0 { 199 } else { 201 };
                        let ohlc = if external {
                            [200, 201, 199, close]
                        } else if reverse && w.start >= p.holdout && slot > 30 {
                            prices(DAYS - 1 - (d - (306 - FIRST)), slot)
                        } else {
                            prices(d, slot)
                        };
                        Revision {
                            rev: 1,
                            confirmed: Some(w.end),
                            received: w.end,
                            data: Candle {
                                start: w.start,
                                end: w.end,
                                quote: Some(Quote { ohlc, volume: 1 }),
                            },
                        }
                    })
                    .collect::<Vec<_>>()
            };
            let packet = |key, series, observations| Packet {
                key,
                series,
                observations,
                calendar: (windows[0].start == FIRST * DAY).then_some(&calendar),
            };
            db.sync(
                windows.last().unwrap().end,
                &[
                    packet(&p.key, &series(&p.key), &quotes(false)),
                    packet(&profile.external, &series(&profile.external), &quotes(true)),
                ],
            )?;
        }
    }
    let mut journal = Journal::default();
    assert_eq!(journal.import_json(&serde_json::to_string(&news)?)?, 1);
    let last = db.observe_at((FIRST + days) * DAY)?;
    Ok((db, p, profile, journal, last))
}
