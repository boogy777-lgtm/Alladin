//! Контрольный прогон P5 и P6. Время синхронизации пакетов исключено.
use alladin::{
    archive::{market::*, Result},
    context::{Journal, Profile},
    episodes::Settings,
    frames::Frame,
};
use std::time::Instant;
fn main() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let series = Series {
        source: "SIM".into(),
        venue: "SIM".into(),
        instrument: "A".into(),
        mode: "REG".into(),
        period_seconds: 300,
        currency: "RUB".into(),
        calendar: "UTC".into(),
        adjustment: Adjustment::Raw,
    };
    let ext = Series {
        instrument: "B".into(),
        ..series.clone()
    };
    let calendar = Calendar {
        rev: 1,
        received: 0,
        confirmed: Some(0),
        data: (0..20100)
            .map(|i| Window {
                start: i * 300,
                end: i * 300 + 300,
                tick_micros: 1,
                units_per_base: 1,
            })
            .collect(),
    };
    let mut rows: Vec<_> = calendar
        .data
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let p = 10000 + (37 * i as i64) % 59;
            Revision {
                rev: 1,
                confirmed: Some(w.end),
                received: w.end,
                data: Candle {
                    start: w.start,
                    end: w.end,
                    quote: Some(Quote {
                        ohlc: [p, p + 5, p - 5, p + 1],
                        volume: 100,
                    }),
                },
            }
        })
        .collect();
    let cfg = Settings::default();
    let profile = Profile {
        primary: "A".into(),
        external: "B".into(),
        lag: 300,
        max_age: 600,
        source: "SIM".into(),
    };
    let j = Journal::default();
    for (from, to, expected) in [
        (0, 20000, 20000),
        (20000, 20100, 100),
        (20000, 20100, 0),
        (19999, 20000, 20100),
    ] {
        if from == 19999 {
            rows[from].rev += 1;
            rows[from].received = 20100 * 300 + 1;
            rows[from].data.quote.as_mut().unwrap().ohlc = [10123; 4];
        }
        let cal = (from == 0).then_some(&calendar);
        let batch = m.sync(
            rows[to - 1].received,
            &[
                Packet {
                    key: "A",
                    series: &series,
                    calendar: cal,
                    observations: &rows[from..to],
                },
                Packet {
                    key: "B",
                    series: &ext,
                    calendar: cal,
                    observations: &rows[from..to],
                },
            ],
        )?;
        let t = Instant::now();
        let (snapshot, steps) = m.resume_study("A", Frame::Native, batch, &cfg)?;
        let incremental = t.elapsed();
        let t = Instant::now();
        let full = m.study("A", Frame::Native, batch, &cfg)?;
        let replay = t.elapsed();
        assert_eq!(snapshot, full);
        assert_eq!(steps, expected);
        let t = Instant::now();
        let context = j.evaluate(&m, batch, 0, &profile)?;
        let context_time = t.elapsed();
        assert_eq!(context, j.evaluate(&m, batch, 0, &profile)?);
        println!("Срез {batch}, свечей {}, шагов {steps}, возобновление {:?}, полный расчёт {:?}, контактов {}, P6 {:?}, R08 {:?}",full.study.bars,incremental,replay,full.study.contacts,context_time,context.r08.quality);
    }
    Ok(())
}
