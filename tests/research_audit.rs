//! REQ-15. Одна поддержка, два полных часа и 12 закрытий после контакта.
use alladin::{
    analysis::{Boundary, Reaction},
    archive::{market::*, Result},
    episodes::{Direction, Manual, Settings},
    research::Protocol,
};

const CONTACT: i64 = 25 * 300;
const DUE: i64 = CONTACT + 12 * 300;

fn protocol() -> Protocol {
    Protocol {
        key: "SUPPORT".into(),
        settings: Settings {
            automatic: false,
            periods: vec![],
            manual: vec![Manual {
                id: "A".into(),
                revision: 1,
                entered: 0,
                low: 99,
                high: 100,
            }],
            ..Settings::default()
        },
        calibration: 60 * 86400,
        holdout: 90 * 86400,
        end: 120 * 86400,
    }
}

fn rows() -> Vec<Revision<Candle>> {
    (0..37)
        .map(|i| {
            let end = (i + 1) * 300;
            let ohlc = match i {
                0..=11 => [180; 4],
                12..=23 => [150; 4],
                25 => [100, 110, 100, 102],
                36 => [98; 4],
                _ => [100; 4],
            };
            Revision {
                rev: 1,
                confirmed: Some(end),
                received: end,
                data: Candle {
                    start: i * 300,
                    end,
                    quote: Some(Quote { ohlc, volume: 1 }),
                },
            }
        })
        .collect()
}

fn series() -> Series {
    Series {
        source: "SIM".into(),
        venue: "OFFLINE".into(),
        instrument: "SUPPORT".into(),
        mode: "REG".into(),
        period_seconds: 300,
        currency: "RUB".into(),
        calendar: "UTC".into(),
        adjustment: Adjustment::Raw,
    }
}

fn calendar() -> Calendar {
    Calendar {
        rev: 1,
        confirmed: Some(0),
        received: 0,
        data: (0..37)
            .map(|i| Window {
                start: i * 300,
                end: (i + 1) * 300,
                tick_micros: 1,
                units_per_base: 1,
            })
            .collect(),
    }
}

fn sync(db: &mut Market, at: i64, data: &[Revision<Candle>]) -> Result<i64> {
    db.sync(
        at,
        &[Packet {
            key: "SUPPORT",
            series: &series(),
            calendar: Some(&calendar()),
            observations: data,
        }],
    )
}

#[test]
fn missing_slot_defers_fact_even_after_early_bounce_and_upper_hit() -> Result<()> {
    let path = std::env::temp_dir().join(format!("alladin-research-{}.db", std::process::id()));
    let mut db = Market::open(&path)?;
    let p = protocol();
    let mut data = rows();
    let contact = sync(&mut db, CONTACT, &data[..25])?;
    let first = db.research(&p, contact)?;
    let pending = db.journal(&p, contact)?;
    assert_eq!(pending.len(), 1);
    assert_eq!((pending[0].batch, pending[0].decision), (contact, CONTACT));
    assert!(pending[0].fact.is_none());
    let early = sync(&mut db, CONTACT + 300, &data[25..26])?;
    db.research(&p, early)?;
    assert_eq!(db.journal(&p, early)?, pending);
    let gap = sync(&mut db, DUE, &data[27..])?;
    db.research(&p, gap)?;
    assert_eq!(db.journal(&p, gap)?, pending);
    drop(db);

    let mut db = Market::open(&path)?;
    let late = DUE + 60;
    let clock = db.observe_at(late)?;
    data[26].received = late;
    let done = sync(&mut db, late, &data[26..27])?;
    assert_eq!(sync(&mut db, late, &data[26..27])?, done);
    db.research(&p, done)?;
    assert_eq!(db.journal(&p, clock)?, pending);
    let final_rows = db.journal(&p, done)?;
    assert_eq!(final_rows.len(), 1);
    let fact = final_rows[0].fact.as_ref().unwrap();
    assert_eq!((fact.batch, fact.known), (done, late));
    assert_eq!(
        (fact.reaction, fact.path, fact.direction),
        (Reaction::Bounce, Boundary::Upper, Direction::Down)
    );
    assert_eq!(db.research(&p, contact)?, first);
    assert_eq!(db.journal(&p, contact)?, pending);
    assert_eq!(db.journal(&p, done)?, final_rows);
    drop(db);
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn full_replay_keeps_the_original_decision_and_first_mature_fact() -> Result<()> {
    let p = protocol();
    let mut data = rows();
    let mut online = Market::open(":memory:")?;
    let mut replay = Market::open(":memory:")?;
    for db in [&mut online, &mut replay] {
        sync(db, CONTACT, &data[..25])?;
    }
    online.research(&p, 1)?;
    let original = online.journal(&p, 1)?;
    // В другом пакете той же секунды исправлен часовой тренд.
    data[23].rev = 2;
    data[23].received = CONTACT;
    data[23].data.quote.as_mut().unwrap().ohlc = [200; 4];
    for db in [&mut online, &mut replay] {
        sync(db, CONTACT, &data[23..24])?;
        sync(db, DUE, &data[25..])?;
    }
    online.research(&p, 3)?;
    let mature = online.journal(&p, 3)?;
    assert_eq!(mature.len(), 1);
    assert_eq!(mature[0].fact.as_ref().unwrap().path, Boundary::Upper);
    data[25].rev = 2;
    data[25].received = DUE + 1;
    data[25].data.quote.as_mut().unwrap().ohlc = [100, 100, 90, 98];
    for db in [&mut online, &mut replay] {
        sync(db, DUE + 1, &data[25..26])?;
    }
    assert_eq!(online.research(&p, 4)?, replay.research(&p, 4)?);
    for db in [online, replay] {
        assert_eq!(db.journal(&p, 2)?, original);
        assert_eq!(db.journal(&p, 4)?, mature);
    }
    Ok(())
}

#[test]
fn contact_delivered_after_close_never_becomes_a_live_forecast() -> Result<()> {
    let p = protocol();
    let mut db = Market::open(":memory:")?;
    let data = rows();
    sync(&mut db, CONTACT + 1, &data[..25])?;
    let done = sync(&mut db, DUE, &data[25..])?;
    db.research(&p, done)?;
    assert!(db.journal(&p, done)?.is_empty());
    Ok(())
}

#[test]
fn incompatible_middle_window_cannot_settle_the_frozen_schedule() -> Result<()> {
    let p = protocol();
    let mut db = Market::open(":memory:")?;
    let mut data = rows();
    let contact = sync(&mut db, CONTACT, &data[..25])?;
    db.research(&p, contact)?;
    let frozen = db.journal(&p, contact)?;
    assert_eq!(frozen.len(), 1);
    // Общий срок и число свечей не изменились. Одно окно торгов сокращено.
    let mut changed = calendar();
    changed.rev = 2;
    changed.received = DUE;
    changed.data[30].end -= 60;
    data[30].data.end -= 60;
    let revised = db.sync(
        DUE,
        &[Packet {
            key: &p.key,
            series: &series(),
            calendar: Some(&changed),
            observations: &data[25..],
        }],
    )?;
    db.research(&p, revised)?;
    assert_eq!(db.journal(&p, revised)?, frozen);
    Ok(())
}

#[test]
fn simultaneous_supports_cast_one_vote_in_manual_id_order() -> Result<()> {
    let mut p = protocol();
    p.settings.manual.insert(
        0,
        Manual {
            id: "B".into(),
            low: 102,
            high: 102,
            ..p.settings.manual[0].clone()
        },
    );
    let mut data = rows();
    data[24].data.quote.as_mut().unwrap().ohlc = [103, 103, 99, 100];
    let mut db = Market::open(":memory:")?;
    sync(&mut db, CONTACT, &data[..25])?;
    let done = sync(&mut db, DUE, &data[25..])?;
    db.research(&p, done)?;
    let journal = db.journal(&p, done)?;
    assert_eq!(journal.len(), 1);
    // Цена 102 даёт отскок для A. У B два следующих закрытия по 100 дают пробой.
    assert_eq!(journal[0].fact.as_ref().unwrap().reaction, Reaction::Bounce);
    Ok(())
}

#[test]
fn fact_at_the_exact_cutoff_cannot_enter_either_sample() -> Result<()> {
    for cutoff in [DUE, DUE + 60] {
        let p = Protocol {
            calibration: CONTACT,
            holdout: cutoff,
            ..protocol()
        };
        let mut db = Market::open(":memory:")?;
        let data = rows();
        sync(&mut db, CONTACT, &data[..25])?;
        // Вторая поставка приходит на самой границе, иногда позже срока.
        let batch = sync(&mut db, cutoff, &data[25..])?;
        let report = db.research(&p, batch)?;
        let journal = db.journal(&p, batch)?;
        assert_eq!(journal[0].fact.as_ref().unwrap().known, cutoff);
        for target in report.targets {
            let cal = target.calibration;
            assert_eq!((cal.total, cal.pending, cal.abstained), (1, 1, 0));
            assert_eq!((target.h1.total, target.h2.total), (0, 0));
        }
    }
    Ok(())
}

#[test]
fn reconstructed_cli_timetable_cannot_prove_confirmation() -> Result<()> {
    use alladin::{
        analysis::Bar,
        archive::{Archive, Edition},
    };
    let p = protocol();
    let data: Vec<_> = rows()
        .into_iter()
        .map(|r| {
            let [open, high, low, close] = r.data.quote.unwrap().ohlc;
            Edition {
                slot: r.data.start / 300 + 1,
                known: r.received,
                rev: 1,
                bar: Bar {
                    ts: r.data.start,
                    open,
                    high,
                    low,
                    close,
                },
                volume: 1,
            }
        })
        .collect();
    let old = std::env::temp_dir().join(format!("alladin-support-v1-{}.db", std::process::id()));
    let new = old.with_extension("v2");
    let mut cli = Archive::open(&old, &p.key)?;
    cli.sync(&data[..25])?;
    cli.sync(&data[25..])?;
    drop(cli);
    let mut db = Market::migrate_copy(&old, &new, &p.key, &series(), &calendar())?;
    let result = db.research(&p, 2);
    drop(db);
    std::fs::remove_file(old)?;
    std::fs::remove_file(new)?;
    assert!(result.is_err());
    Ok(())
}

#[test]
fn protocol_change_cannot_move_an_existing_contact_to_another_sample() -> Result<()> {
    let mut db = Market::open(":memory:")?;
    let data = rows();
    let first = sync(&mut db, CONTACT, &data[..25])?;
    let p = protocol();
    let mut changed = p.clone();
    changed.calibration = CONTACT;
    changed.settings.version += 1;
    let original = db.research(&p, first)?;
    assert_eq!((original.training_contacts, original.training), (1, 0));
    assert!(db.journal(&p, first)?[0].forecasts.iter().all(|f| f
        .h1
        .iter()
        .all(|counts| counts.probabilities().is_none())
        && f.h2.is_none()));
    let last = sync(&mut db, DUE, &data[25..])?;
    assert!(db.research(&changed, last).is_err());
    assert!(db.journal(&p, last).is_err());
    assert_eq!(db.research(&p, last)?.training, 1);
    assert_eq!(db.research(&p, first)?, original);
    Ok(())
}
