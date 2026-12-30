//! Дополнительные испытания P5. Входные цены — миллионные доли валюты.
use alladin::{
    analysis::{Boundary, Reaction},
    archive::{market::*, Result},
    episodes::{Direction, Manual, Settings},
    frames::Frame,
};

const KEY: &str = "P5";
const STEP: i64 = 300;

fn settings(entered: i64) -> Settings {
    Settings {
        automatic: false,
        periods: vec![],
        manual: vec![Manual {
            id: "A".into(),
            revision: 1,
            entered,
            low: 99,
            high: 100,
        }],
        ..Settings::default()
    }
}

fn seed(rows: &[(i64, [i64; 4])]) -> Result<(Market, i64)> {
    let mut db = Market::open(":memory:")?;
    let series = Series {
        source: "SIM".into(),
        venue: "OFFLINE".into(),
        instrument: KEY.into(),
        mode: "REG".into(),
        currency: "RUB".into(),
        calendar: "UTC".into(),
        period_seconds: STEP,
        adjustment: Adjustment::Raw,
    };
    let cal = Calendar {
        rev: 1,
        confirmed: Some(0),
        received: 0,
        data: rows
            .iter()
            .map(|(slot, _)| Window {
                start: slot * STEP,
                end: (slot + 1) * STEP,
                tick_micros: 1,
                units_per_base: 1,
            })
            .collect(),
    };
    let observations: Vec<_> = cal
        .data
        .iter()
        .zip(rows)
        .map(|(w, (_, ohlc))| Revision {
            rev: 1,
            confirmed: Some(w.end),
            received: w.end,
            data: Candle {
                start: w.start,
                end: w.end,
                quote: Some(Quote {
                    ohlc: *ohlc,
                    volume: 1,
                }),
            },
        })
        .collect();
    let batch = db.sync(
        cal.data.last().unwrap().end,
        &[Packet {
            key: KEY,
            series: &series,
            calendar: Some(&cal),
            observations: &observations,
        }],
    )?;
    Ok((db, batch))
}

#[test]
fn expired_wedge_cannot_support_a_new_contact_after_a_break() -> Result<()> {
    // Клин подтверждён в 1800 с. Вершина в 3450 с предшествует открытию в 3600 с.
    let (db, cut) = seed(&[
        (0, [115; 4]),
        (1, [120; 4]),
        (2, [100; 4]),
        (3, [114; 4]),
        (4, [98; 4]),
        (5, [102; 4]),
        (12, [100; 4]),
    ])?;
    let state = db.study(KEY, Frame::Native, cut, &settings(1500))?.study;
    let attempt = state.tracks[0].last.as_ref().unwrap();
    assert_eq!(attempt.contact.bar.ts, 3600);
    assert!(attempt.wedge.is_none());
    assert_eq!(attempt.hypotheses().len(), 2);
    Ok(())
}

#[test]
fn future_manual_edits_are_absent_even_from_the_serialized_cut() -> Result<()> {
    let (mut db, cut) = seed(&[(0, [103; 4]), (1, [100; 4]), (2, [98; 4])])?;
    let mut cfg = settings(0);
    let (before, steps) = db.resume_study(KEY, Frame::Native, cut, &cfg)?;
    assert_eq!(steps, 3);
    cfg.manual.push(Manual {
        id: "A".into(),
        revision: 2,
        entered: before.decision + 1,
        low: 1,
        high: 2,
    });
    let replay = db.study(KEY, Frame::Native, cut, &cfg)?;
    assert_eq!(serde_json::to_vec(&before)?, serde_json::to_vec(&replay)?);
    let (after, steps) = db.resume_study(KEY, Frame::Native, cut, &cfg)?;
    assert_eq!(steps, 0);
    assert_eq!(before, after);
    Ok(())
}

#[test]
fn one_bar_horizon_respects_signed_prices_zero_and_inclusive_bps() -> Result<()> {
    let cfg = Settings {
        horizon: 1,
        flat_bps: 100,
        upper: i64::MAX,
        lower: i64::MAX,
        ..settings(0)
    };
    for (open, close, direction, path) in [
        (100, 101, Direction::Flat, Boundary::Timeout),
        (100, 99, Direction::Flat, Boundary::Timeout),
        (-100, -98, Direction::UndefinedBase, Boundary::Timeout),
        (0, 1, Direction::UndefinedBase, Boundary::Timeout),
        (i64::MAX, i64::MIN, Direction::Down, Boundary::Lower),
        (
            i64::MIN,
            i64::MAX,
            Direction::UndefinedBase,
            Boundary::Upper,
        ),
    ] {
        let (mut db, cut) = seed(&[
            (0, [105; 4]),
            (1, [100; 4]),
            (2, [open, open.max(close), open.min(close), close]),
        ])?;
        let (snap, _) = db.resume_study(KEY, Frame::Native, cut, &cfg)?;
        let attempt = snap.study.tracks[0].last.as_ref().unwrap();
        assert_eq!(attempt.reaction, Reaction::Timeout);
        assert_eq!((attempt.direction, attempt.path), (direction, path));
        let (again, steps) = db.resume_study(KEY, Frame::Native, cut, &cfg)?;
        assert_eq!(steps, 0);
        assert_eq!(again, snap);
    }
    Ok(())
}

#[test]
fn invalid_settings_do_not_replace_a_valid_checkpoint() -> Result<()> {
    let (mut db, cut) = seed(&[(0, [105; 4]), (1, [100; 4])])?;
    let cfg = settings(0);
    let (prior, _) = db.resume_study(KEY, Frame::Native, cut, &cfg)?;
    let mut repeated = cfg.clone();
    repeated.manual.push(cfg.manual[0].clone());
    for invalid in [
        repeated,
        Settings {
            periods: vec![5, 5],
            ..cfg.clone()
        },
        Settings {
            horizon: 0,
            ..cfg.clone()
        },
        Settings {
            lower: 0,
            ..cfg.clone()
        },
        Settings {
            tolerance: -1,
            ..cfg.clone()
        },
    ] {
        assert!(db.resume_study(KEY, Frame::Native, cut, &invalid).is_err());
    }
    assert_eq!(db.resume_study(KEY, Frame::Native, cut, &cfg)?, (prior, 0));
    Ok(())
}

#[test]
fn withdrawal_inside_an_aggregate_blocks_the_tail_and_repair_restores_it() -> Result<()> {
    use alladin::frames::Partial;

    // Три полных окна M15 и последняя укороченная свеча, исключённая настройкой.
    let rows = [106, 105, 103, 102, 100, 101, 105, 106, 108, 109];
    let (mut db, first) = seed(&(0..).zip(rows.map(|p| [p; 4])).collect::<Vec<_>>())?;
    let frame = Frame::Fixed {
        seconds: 900,
        anchor: 0,
        partial: Partial::Drop,
    };
    let cfg = settings(0);
    let view = db.replay(KEY, first)?;
    let (original, n) = db.resume_study(KEY, frame, first, &cfg)?;
    assert_eq!((n, original.study.contacts), (3, 1));
    assert!(
        !original.study.tracks[0]
            .last
            .as_ref()
            .unwrap()
            .retrospective
    );
    let mut revision = view.slots[4].observation.clone().unwrap();
    let quote = revision.data.quote.take();
    for (rev, value) in [(2, None), (3, quote)] {
        revision.rev = rev;
        revision.received = view.decision + rev;
        revision.data.quote = value;
        let batch = db.sync(
            revision.received,
            &[Packet {
                key: KEY,
                series: &view.series,
                calendar: None,
                observations: std::slice::from_ref(&revision),
            }],
        )?;
        let (snapshot, steps) = db.resume_study(KEY, frame, batch, &cfg)?;
        assert_eq!(snapshot, db.study(KEY, frame, batch, &cfg)?);
        if rev == 2 {
            assert_eq!(steps, 1);
            assert_eq!(snapshot.gap, Some(4 * STEP));
            assert_eq!((snapshot.study.bars, snapshot.study.contacts), (1, 0));
        } else {
            assert_eq!(steps, 2);
            assert!(
                snapshot.study.tracks[0]
                    .last
                    .as_ref()
                    .unwrap()
                    .retrospective
            );
            assert_eq!(snapshot.gap, None);
            assert_eq!((snapshot.study.bars, snapshot.study.contacts), (3, 1));
            assert_eq!(snapshot.study.known, Some(revision.received));
        }
    }
    assert_eq!(db.resume_study(KEY, frame, first, &cfg)?, (original, 0));
    Ok(())
}
