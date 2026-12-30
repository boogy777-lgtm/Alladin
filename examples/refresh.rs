//! Файл SQLite, 120 сессий по 43 M5, один EMA200. Никаких внешних данных.
#[path = "refresh/fixture.rs"]
mod fixture;

use alladin::archive::{
    market::{refresh::*, Market, Packet},
    Result,
};
use fixture::*;
use std::{fs, time::Instant};

fn main() -> Result<()> {
    let path = std::env::temp_dir().join(format!("alladin-p4-bench-{}.db", std::process::id()));
    let (s, c, rows, p) = source(120);
    let ticket = Gate::default().begin().unwrap();
    let mut times = [[0u128; 7]; 11];
    for (i, sample) in times.iter_mut().enumerate() {
        // У каждой серии измерений своя база. Запись всех окон за одно
        // открытие не должна оставить точку для расчёта последних 430.
        fs::File::create_new(&path)?;
        let mut m = Market::open(&path)?;
        let start = Instant::now();
        let initial = m.refresh(&mut Finam::new(&s, &c, &rows), 120 * DAY, &p, &ticket)?;
        sample[5] = start.elapsed().as_micros();
        assert_eq!(initial.slots_read, rows.len());
        drop(m);
        fs::remove_file(&path)?;
        let mut m = Market::open(&path)?;
        m.refresh(
            &mut Finam::new(&s, &c, &rows[..110 * COUNT]),
            110 * DAY,
            &p,
            &ticket,
        )?;
        let tail = &rows[110 * COUNT - 1..];
        let start = Instant::now();
        let run = m.refresh(&mut Finam::new(&s, &c, tail), 120 * DAY, &p, &ticket)?;
        sample[0] = start.elapsed().as_micros();
        let start = Instant::now();
        let full = m.evaluate(&p, run.snapshot.batch)?;
        sample[1] = start.elapsed().as_micros();
        assert_eq!(full, run.snapshot);
        assert_eq!(full.outputs, initial.snapshot.outputs);
        let mut sim = Finam::new(&s, &c, &rows[rows.len() - 1..]);
        let start = Instant::now();
        let repeated = m.refresh(&mut sim, 120 * DAY, &p, &ticket)?;
        sample[2] = start.elapsed().as_micros();
        assert_eq!(repeated.slots_read, 0);
        assert!(sim.requests.is_empty());
        assert_eq!(full, repeated.snapshot);
        let start = Instant::now();
        let card = saved(&path)?.unwrap();
        sample[3] = start.elapsed().as_micros();
        assert_eq!(card.batch, full.batch);
        let mut fix = rows[113 * COUNT].clone();
        fix.rev = 2;
        fix.received = 120 * DAY + 1;
        fix.data.quote.as_mut().unwrap().ohlc = [75_000_000; 4];
        let start = Instant::now();
        let revised = m.refresh(
            &mut Finam::new(&s, &c, std::slice::from_ref(&fix)),
            120 * DAY + 1,
            &p,
            &ticket,
        )?;
        sample[4] = start.elapsed().as_micros();
        assert_eq!(revised.snapshot, m.evaluate(&p, revised.snapshot.batch)?);
        if i == 0 {
            println!(
                "tail={} full={} retry={} correction={} old_batch={}",
                run.slots_read, card.bars, repeated.slots_read, revised.slots_read, card.batch
            );
        }
        assert_eq!(run.slots_read, 10 * COUNT);
        assert_eq!(revised.slots_read, 10 * COUNT);
        drop(m);
        fs::remove_file(&path)?;
        // Без поставки. Курсор на 110 сессиях, двухфазный интерфейс P3.
        let mut m = Market::open(&path)?;
        m.refresh(
            &mut Finam::new(&s, &c, &rows[..110 * COUNT]),
            110 * DAY,
            &p,
            &ticket,
        )?;
        let batch = m.sync(
            120 * DAY,
            &[Packet {
                key: KEY,
                series: &s,
                calendar: None,
                observations: &tail[1..],
            }],
        )?;
        let start = Instant::now();
        let incremental = m.run(batch)?;
        sample[6] = start.elapsed().as_micros();
        assert_eq!(incremental.slots_read, 10 * COUNT);
        assert_eq!(incremental.snapshot, full);
        drop(m);
        fs::remove_file(&path)?;
    }
    for (k, name) in [
        "tail",
        "full",
        "repeat",
        "saved",
        "correction",
        "initial",
        "run",
    ]
    .iter()
    .enumerate()
    {
        times.sort_unstable_by_key(|r| r[k]);
        println!("{name}_median_us={}", times[times.len() / 2][k]);
    }
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        if let Some(line) = status.lines().find(|line| line.starts_with("VmHWM:")) {
            println!("{line}");
        }
    }
    Ok(())
}
