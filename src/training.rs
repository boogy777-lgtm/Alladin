//! Два воспроизводимых учебных ряда. База хранит версии котировок и прогнозов.
//! Положение учебных часов хранится отдельно от истории в журнале приложения.
use crate::{
    analysis::Ema,
    archive::{
        market::{
            refresh::{Finam, Ticket},
            *,
        },
        Result,
    },
    context::{Journal, Profile},
    episodes::{Manual, Settings},
    frames::Frame,
    plan::{Node, Plan},
    research::Protocol,
};
use serde_json::{json, Value};
use std::path::Path;

pub struct Sample {
    pub db: Market,
    pub protocol: Protocol,
    pub market: Value,
    pub progress: Value,
}

const DAY: i64 = 86400;
const START: i64 = 1767225600; // 01.01.2026 UTC
const STEP: i64 = 300;
const RUB: i64 = 1_000_000;
const EXTERNAL: &str = "SIM.INDEX";

fn start(d: i64) -> i64 {
    START + d * DAY + 9 * 3600
}

fn series(key: &str) -> Series {
    Series {
        source: "SIM".into(),
        venue: "OFFLINE".into(),
        instrument: key.into(),
        mode: "REG".into(),
        period_seconds: STEP,
        currency: "RUB".into(),
        calendar: "UTC".into(),
        adjustment: Adjustment::Raw,
    }
}

fn protocol(key: &str, last: i64) -> Protocol {
    Protocol {
        key: key.into(),
        settings: Settings {
            automatic: false,
            periods: vec![],
            manual: (0..=last / 2)
                .map(|d| Manual {
                    id: "A".into(),
                    revision: d as u32 + 1,
                    entered: start(d * 2),
                    low: 99 * RUB,
                    high: 100 * RUB,
                })
                .collect(),
            ..Settings::default()
        },
        calibration: START + 24 * DAY,
        holdout: START + 96 * DAY,
        end: START + 97 * DAY,
    }
}

// Календарь известен заранее. Первый час и второй час закрываются на 180 и 150.
// Для первой границы support/1 фиксирует 10 единиц входа, т.е. 0,000010 ₽.
fn prices(d: i64, i: usize, ambiguous: bool) -> [i64; 4] {
    let curve = [
        192, 188, 191, 187, 190, 185, 183, 186, 184, 179, 182, 180, 175, 172, 174, 166, 168, 164,
        159, 161, 157, 154, 158, 150,
    ];
    match i {
        0..=23 => {
            let close = curve[i];
            let open = if i == 0 { 195 } else { curve[i - 1] };
            [open, open.max(close) + 2, open.min(close) - 1, close]
        }
        24..=29 => {
            let p = if d / 4 % 2 == 0 {
                [125, 130, 110, 124, 108, 112]
            } else {
                [139, 133, 127, 122, 118, 112]
            };
            let x = p[i - 24];
            [x + 1, x + 2, x - 1, x]
        }
        30 => [112, 130, 100, 100],
        _ => {
            let first = [102, 98, 100][(d % 3) as usize];
            let last = [105, 97, 100][((d + d / 3) % 3) as usize];
            let open = if i == 31 { 100 } else { first };
            let close = if i == 42 { last } else { first };
            if i == 31 && ambiguous {
                [100, 104, 96, close]
            } else {
                [open, open.max(close), open.min(close), close]
            }
        }
    }
    .map(|x| x * RUB)
}

fn row(w: Window, ohlc: [i64; 4], delay: i64) -> Revision<Candle> {
    Revision {
        rev: 1,
        received: w.end + delay,
        confirmed: Some(w.end),
        data: Candle {
            start: w.start,
            end: w.end,
            quote: Some(Quote { ohlc, volume: 10 }),
        },
    }
}

fn inputs(last: i64) -> Result<(Calendar, Journal)> {
    let mut news = vec![];
    let mut windows = vec![];
    for d in 0..=last {
        let at = start(d) + 31 * STEP;
        news.push(json!({"source":"LOCAL","id":format!("n{d}"),"rev":1,
            "published":at,"received":at,"data":{"News":{
            "actual":if d/2%2==0 {1}else{-1},"expected":0,"until":at+STEP}}}));
        for i in 0..43 {
            let start = start(d) + i * STEP;
            windows.push(Window {
                start,
                end: start + STEP,
                tick_micros: 1,
                units_per_base: 1,
            });
        }
    }
    let mut journal = Journal::default();
    journal.import_json(&serde_json::to_string(&news)?)?;
    Ok((
        Calendar {
            rev: 1,
            received: 0,
            confirmed: Some(0),
            data: windows,
        },
        journal,
    ))
}

// Пары срезов обучения. После прерывания продолжаем с первого пропущенного пакета.
// На дне решения сначала фиксируем внешний ряд, затем отдельно обращаемся к P4.
fn seed(
    db: &mut Market,
    primary: &Series,
    cal: &Calendar,
    last: i64,
    ticket: &Ticket,
) -> Result<()> {
    let external = series(EXTERNAL);
    let known = db.as_of(i64::MAX)?.unwrap_or(0);
    for d in 0..=last {
        let day = &cal.data[d as usize * 43..][..43];
        for (part, range) in [(0, 0..31), (1, 31..43)] {
            if 2 * d + part < known || (d == last && part == 1) {
                continue;
            }
            ticket.check()?;
            let at = day[range.end - 1].end;
            let calendar = (d == 0 && part == 0).then_some(cal);
            let quotes: Vec<_> = range
                .clone()
                .map(|i| row(day[i], prices(d, i, false), 0))
                .collect();
            let index: Vec<_> = range
                .map(|i| {
                    row(
                        day[i],
                        [200, 201, 199, if d / 8 % 2 == 0 { 199 } else { 201 }].map(|x| x * RUB),
                        0,
                    )
                })
                .collect();
            let packets = [
                Packet {
                    key: EXTERNAL,
                    series: &external,
                    calendar,
                    observations: &index,
                },
                Packet {
                    key: &primary.instrument,
                    series: primary,
                    calendar,
                    observations: &quotes,
                },
            ];
            db.sync(at, &packets[..if d == last { 1 } else { 2 }])?;
        }
    }
    Ok(())
}

// Передаём одну сессию. EMA считают штатные блоки по всему непрерывному префиксу.
fn chart(db: &Market, key: &str, batch: i64, since: i64) -> Result<Vec<Value>> {
    let mut emas = [Ema::default(), Ema::default()];
    let mut bars = vec![];
    for slot in db.replay(key, batch)?.slots {
        let b = slot.adjusted.ok_or("В истории пропуск")?;
        emas[0].push(3, b.close)?;
        emas[1].push(9, b.close)?;
        if b.ts >= since {
            bars.push(
                json!({"end":slot.window.end,"ohlc":[b.open,b.high,b.low,b.close],
                "ema3":emas[0].value(),"ema9":emas[1].value()}),
            );
        }
    }
    Ok(bars)
}

pub fn prepare(dir: &Path, key: &str, stage: u8, ticket: &Ticket) -> Result<Sample> {
    let last = match key {
        "SIM.A" => 96,
        "SIM.B" => 3,
        _ => return Err("Нет такого учебного инструмента".into()),
    };
    let decision = start(last) + 31 * STEP;
    let due = decision + 12 * STEP;
    let times = [decision, due, due + 60, due + 120];
    let at = *times.get(stage as usize).ok_or("Недопустимый этап")?;
    ticket.check()?;
    let mut db = Market::open(dir.join(format!("training-1-{key}.db")))?;
    let p = protocol(key, last);
    let profile = Profile {
        primary: key.into(),
        external: EXTERNAL.into(),
        source: "LOCAL".into(),
        max_age: STEP,
        lag: 0,
    };
    let (cal, journal) = inputs(last)?;
    let primary = series(key);
    let plan = Plan {
        version: 1,
        nodes: vec![
            Node::Bars {
                id: "m5".into(),
                key: key.into(),
                currency: "RUB".into(),
                frame: Frame::Native,
            },
            Node::Ema {
                id: "ema3".into(),
                input: "m5".into(),
                currency: "RUB".into(),
                period: 3,
            },
            Node::Ema {
                id: "ema9".into(),
                input: "m5".into(),
                currency: "RUB".into(),
                period: 9,
            },
        ],
    };

    if db.current()?.is_none() {
        seed(&mut db, &primary, &cal, last, ticket)?;
    }
    let mut rows: Vec<_> = cal.data[last as usize * 43..]
        .iter()
        .enumerate()
        .map(|(i, &w)| row(w, prices(last, i, last == 3), if i < 31 { 0 } else { 60 }))
        .collect();
    let mut corrected = rows[42].clone();
    corrected.rev = 2;
    corrected.received = times[3];
    corrected.data.quote = Some(Quote {
        ohlc: [100, 100, 94, 94].map(|x| x * RUB),
        volume: 10,
    });
    rows.push(corrected);

    for &time in times.iter().take(stage as usize + 1) {
        ticket.check()?;
        let current = db.as_of(i64::MAX)?.unwrap_or(0);
        if current > 0 && db.decision_at(current)? > time {
            continue;
        }
        if time == due {
            db.observe_at(time)?;
        } else {
            db.refresh(&mut Finam::new(&primary, &cal, &rows), time, &plan, ticket)?;
        }
    }
    let batch = db.as_of(at)?.ok_or("Нет учебного среза")?;
    ticket.check()?;
    db.research(&p, batch)?;
    ticket.check()?;
    let mut publication = db
        .meta(&p, batch, &profile, &journal, 1)?
        .pop()
        .filter(|r| r.decision == decision && r.due == due)
        .ok_or("Нет контакта на заданном срезе")?;
    ticket.check()?;
    let fact = publication.fact.take();
    let mut bars = chart(&db, key, publication.batch, start(last))?;
    let contact = bars.last().ok_or("Нет закрытых свечей")?["ohlc"][3]
        .as_i64()
        .ok_or("Нет цены")?;
    let after = match &fact {
        Some(f) => chart(&db, key, f.batch, decision)?,
        None => vec![],
    };
    let progress = json!({"at":at,"stage":stage,"batch":batch,"after":after,"fact":fact});
    let zone = p.settings.manual.last().ok_or("Нет редакции зоны")?;
    let mut market = serde_json::to_value(&publication)?;
    market.as_object_mut().unwrap().remove("fact");
    market["bars"] = Value::Array(std::mem::take(&mut bars));
    market["zone"] = json!([zone.low, zone.high]);
    market["zoneRevision"] = json!(zone.revision);
    market["boundaries"] = json!([contact - p.settings.lower, contact + p.settings.upper]);
    market["versions"] =
        json!("training/1 · M5 · ema/1 · episodes/2 · support/1 · context/2 · meta/1 · paths/1");
    Ok(Sample {
        db,
        protocol: p,
        market,
        progress,
    })
}
