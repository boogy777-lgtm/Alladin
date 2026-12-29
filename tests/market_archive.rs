use alladin::analysis::analyze;
use alladin::archive::{market::*, parse, Archive, Result};

const H: i64 = 3600;
const DAY: i64 = H * 24;
const JAN31: i64 = 1_738_281_600; // 2025-01-31 00:00 UTC
const T: i64 = JAN31 + 10 * H;
const FEB4: i64 = T + 4 * DAY;
const UNIT: i64 = 1_000_000;

fn series(venue: &str, period_seconds: i64) -> Series {
    Series {
        source: "SYN".into(),
        venue: venue.into(),
        instrument: "XYZ".into(),
        mode: "REG".into(),
        period_seconds,
        currency: "RUB".into(),
        calendar: format!("{venue}.UTC"),
        adjustment: Adjustment::ForwardSplit,
    }
}

fn window(start: i64, seconds: i64) -> Window {
    Window {
        start,
        end: start + seconds,
        tick_micros: 10_000,
        units_per_base: 1,
    }
}

fn revision<T>(rev: i64, at: i64, data: T) -> Revision<T> {
    Revision {
        rev,
        confirmed: Some(at),
        received: at,
        data,
    }
}

fn close(w: Window, price: i64) -> Revision<Candle> {
    revision(
        1,
        w.end,
        Candle {
            start: w.start,
            end: w.end,
            quote: Some(Quote {
                ohlc: [price; 4],
                volume: 10,
            }),
        },
    )
}

fn packet<'a>(
    s: &'a Series,
    calendar: Option<&'a Calendar>,
    observations: &'a [Revision<Candle>],
) -> Packet<'a> {
    Packet {
        key: &s.venue,
        series: s,
        calendar,
        observations,
    }
}

#[test]
fn p2_cross_venue_late_h1_calendar_split_correction_and_withdrawal() -> Result<()> {
    let mut db = Market::open(":memory:")?;
    let a = series("A", 300);
    let b = series("B", H);
    let m5 = revision(
        1,
        T,
        (0..12)
            .map(|i| window(T + i * 300, 300))
            .collect::<Vec<_>>(),
    );
    let minute_rows: Vec<_> = m5.data.iter().map(|&w| close(w, 100 * UNIT)).collect();
    let first = window(T, H);
    let h1 = revision(1, T, vec![first, window(T + 2 * H, H)]);
    let t1 = T + 35 * 60;
    let one = db.sync(
        t1,
        &[
            packet(&a, Some(&m5), &minute_rows[..7]),
            packet(&b, Some(&h1), &[]),
        ],
    )?;
    assert_eq!(db.as_of(t1 - 1)?, None);
    assert_eq!(db.replay("A", one)?.slots.len(), 7);
    assert!(db.replay("B", one)?.slots.is_empty());

    let two = db.sync(T + H + 60, &[packet(&a, None, &minute_rows[7..])])?;
    let missing = db.replay("B", two)?;
    assert_eq!(missing.slots.len(), 1);
    assert!(missing.slots[0].observation.is_none());

    let mut late = close(first, 100 * UNIT);
    late.confirmed = Some(T + H + 120);
    late.received = T + H + 420;
    let three = db.sync(
        late.received,
        &[packet(&b, None, std::slice::from_ref(&late))],
    )?;
    let known = db.replay("B", three)?;
    assert_eq!(db.as_of(late.received - 1)?, Some(two));
    assert_eq!(db.as_of(late.received)?, Some(three));
    assert_eq!(known.slots[0].observation.as_ref(), Some(&late));

    // No trades during 11:00–12:00, short session, closed through 3 February.
    let short = window(T + 2 * H, H / 2);
    let split = Window {
        tick_micros: 50_000,
        units_per_base: 2,
        ..window(FEB4, H)
    };
    let revised = revision(2, T + H + 600, vec![first, short, split]);
    let four = db.sync(
        short.end,
        &[packet(&b, Some(&revised), &[close(short, 100 * UNIT)])],
    )?;
    assert_eq!(db.replay("B", four)?.slots.len(), 2);
    assert_eq!(db.as_of(FEB4)?, Some(four));
    let five = db.sync(split.end, &[packet(&b, None, &[close(split, 50 * UNIT)])])?;
    let before = db.replay("B", five)?;
    assert_eq!(before.calendar, revised);
    assert_eq!(
        before
            .slots
            .iter()
            .map(|s| s.adjusted.unwrap().close)
            .collect::<Vec<_>>(),
        [100 * UNIT; 3]
    );
    assert_eq!(before.slots[2].observation, Some(close(split, 50 * UNIT)));

    let correction = revision(3, split.end + 1, close(first, 101 * UNIT).data);
    let six = db.sync(split.end + 1, &[packet(&b, None, &[correction])])?;
    assert_eq!(
        db.replay("B", six)?.slots[0].adjusted.unwrap().close,
        101 * UNIT
    );
    let mut withdrawn = revision(2, split.end + 2, close(short, 100 * UNIT).data);
    withdrawn.data.quote = None;
    let seven = db.sync(split.end + 2, &[packet(&b, None, &[withdrawn])])?;
    let after = db.replay("B", seven)?;
    assert!(after.slots[1].observation.is_some());
    assert!(after.slots[1].adjusted.is_none());
    let stale = revision(2, split.end + 3, close(first, 999 * UNIT).data);
    let eight = db.sync(split.end + 3, &[packet(&b, None, &[stale])])?;
    assert_eq!(db.replay("B", eight)?.slots, after.slots);
    assert_eq!(db.replay("A", eight)?.slots, db.replay("A", two)?.slots);
    assert_eq!(db.replay("B", two)?, missing);
    assert_eq!(db.replay("B", three)?, known);
    assert_eq!(db.replay("B", five)?, before);
    Ok(())
}

#[test]
fn conflicts_and_invalid_input_roll_back_every_series() -> Result<()> {
    let mut db = Market::open(":memory:")?;
    let a = series("A", H);
    let b = series("B", H);
    let w = window(T, H);
    let plan = revision(1, T, vec![w]);
    let old = close(w, UNIT);
    let batch = db.sync(
        w.end,
        &[packet(&a, Some(&plan), std::slice::from_ref(&old))],
    )?;
    let conflict = close(w, 2 * UNIT);
    assert!(db
        .sync(
            w.end,
            &[
                packet(&b, Some(&plan), &[close(w, UNIT)]),
                packet(&a, None, &[conflict])
            ]
        )
        .is_err());
    assert!(db.replay("B", batch).is_err());
    assert!(db.replay("A", batch + 1).is_err());
    let retry = Revision {
        received: w.end + 10,
        ..old.clone()
    };
    assert_eq!(
        db.sync(w.end + 10, &[packet(&a, Some(&plan), &[retry])])?,
        batch
    );
    let changed = Series {
        currency: "USD".into(),
        ..a.clone()
    };
    assert!(db.sync(w.end, &[packet(&changed, None, &[])]).is_err());
    let valid = revision(2, w.end, old.data);
    let mut bad_price = old.data;
    bad_price.quote.as_mut().unwrap().ohlc[0] += 1;
    let mut inverted = old.data;
    inverted.quote.as_mut().unwrap().ohlc[1] = 0;
    let mut negative = old.data;
    negative.quote.as_mut().unwrap().volume = -1;
    for invalid in [
        Revision {
            confirmed: None,
            ..valid.clone()
        },
        Revision {
            confirmed: Some(w.end - 1),
            ..valid.clone()
        },
        Revision {
            confirmed: Some(w.end + 1),
            ..valid.clone()
        },
        Revision {
            received: w.end + 1,
            ..valid.clone()
        },
        Revision {
            rev: 0,
            ..valid.clone()
        },
        Revision {
            data: bad_price,
            ..valid.clone()
        },
        Revision {
            data: inverted,
            ..valid.clone()
        },
        Revision {
            data: negative,
            ..valid.clone()
        },
        Revision {
            data: Candle {
                end: w.end - 1,
                ..old.data
            },
            ..valid.clone()
        },
        close(window(T - H, H), UNIT),
    ] {
        assert!(db.sync(w.end, &[packet(&a, None, &[invalid])]).is_err());
    }
    for bad in [
        revision(2, T, vec![w, w]),
        revision(2, T, vec![window(T + H, H)]),
        revision(
            2,
            T,
            vec![Window {
                tick_micros: 0,
                ..w
            }],
        ),
        revision(
            2,
            T,
            vec![Window {
                units_per_base: i64::MAX,
                ..w
            }],
        ),
        revision(2, w.end + 1, vec![w]),
        revision(1, T, vec![]),
    ] {
        assert!(db.sync(w.end, &[packet(&a, Some(&bad), &[])]).is_err());
    }
    assert!(db
        .sync(T, &[packet(&a, Some(&revision(2, T, vec![w])), &[])])
        .is_err());
    assert_eq!(db.as_of(i64::MAX)?, Some(batch));
    assert_eq!(
        db.replay("A", batch)?.slots[0].observation.as_ref(),
        Some(&old)
    );
    Ok(())
}

#[test]
fn one_key_per_series_and_one_packet_per_key_in_a_cut() -> Result<()> {
    let mut db = Market::open(":memory:")?;
    let a = series("A", H);
    let b = series("B", H);
    let w = window(T, H);
    let plan = revision(1, T, vec![w]);
    let input = [close(w, UNIT)];
    let packet_a = || packet(&a, Some(&plan), &input);
    let alias = || Packet {
        key: "other",
        ..packet_a()
    };
    let collision = || Packet {
        key: "A",
        ..packet(&b, Some(&plan), &input)
    };
    for duplicate in [alias(), collision(), packet_a()] {
        assert!(db.sync(w.end, &[packet_a(), duplicate]).is_err());
        assert_eq!(db.as_of(w.end)?, None);
    }
    assert_eq!(db.sync(w.end, &[packet_a()])?, 1);
    assert_eq!(db.sync(w.end, &[packet_a()])?, 1);
    assert!(db.sync(w.end, &[collision()]).is_err());
    assert!(db.sync(w.end, &[alias()]).is_err());
    Ok(())
}

#[test]
fn retry_old_packet_after_calendar_and_price_replacement() -> Result<()> {
    let mut db = Market::open(":memory:")?;
    let s = series("A", H);
    let w = window(T, H);
    let initial = revision(1, T, vec![w]);
    let original = [close(w, UNIT + 10_000)];
    let input = [packet(&s, Some(&initial), &original)];
    let one = db.sync(w.end, &input)?;
    let revised = revision(
        2,
        w.end + 1,
        vec![Window {
            tick_micros: 50_000,
            ..w
        }],
    );
    let correction = revision(2, w.end + 1, close(w, UNIT).data);
    let two = db.sync(w.end + 1, &[packet(&s, Some(&revised), &[correction])])?;
    assert_eq!(db.sync(w.end, &input)?, two);
    assert_eq!(db.replay("A", one)?.calendar, initial);
    assert_eq!(db.replay("A", two)?.calendar, revised);
    Ok(())
}

#[test]
fn incremental_and_full_input_sets_agree_after_reordering() -> Result<()> {
    let s = series("A", H);
    let a = window(T, H);
    let b = window(T + H, H);
    let plan = revision(1, T, vec![a, b]);
    let mut incremental = Market::open(":memory:")?;
    let mut full = Market::open(":memory:")?;
    let mut rows = [
        close(b, UNIT),
        close(a, UNIT),
        revision(2, b.end + 1, close(a, 2 * UNIT).data),
    ];
    let one = incremental.sync(b.end, &[packet(&s, Some(&plan), &rows[..1])])?;
    assert!(incremental.replay("A", one)?.slots[0].adjusted.is_none());
    let two = incremental.sync(b.end + 1, &[packet(&s, None, &rows[1..])])?;
    rows.reverse();
    let all = full.sync(b.end + 1, &[packet(&s, Some(&plan), &rows)])?;
    assert_eq!(
        incremental.replay("A", two)?.slots,
        full.replay("A", all)?.slots
    );
    Ok(())
}

#[test]
fn migrate_m5_copy_reopen_compare_every_cut_and_roll_back() -> Result<()> {
    let dir = std::env::temp_dir().join(format!(
        "alladin-v2-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    std::fs::create_dir(&dir)?;
    let source = dir.join("old.db");
    let target = dir.join("new.db");
    let key = "DEMO.M5";
    let mut db = Archive::open(&source, key)?;
    let mut snapshots = Vec::new();
    for input in [
        include_str!("../fixtures/base.tsv"),
        include_str!("../fixtures/next.tsv"),
        include_str!("../fixtures/correction.tsv"),
    ] {
        snapshots.push(db.sync(&parse(input.as_bytes())?)?.snapshot);
    }
    drop(db);
    let original = std::fs::read(&source)?;
    let series = series("DEMO", 300);
    let plan = revision(
        1,
        0,
        (0..203)
            .map(|i| Window {
                tick_micros: 1,
                ..window(i * 300, 300)
            })
            .collect::<Vec<_>>(),
    );
    assert!(Market::open(&source).is_err());
    assert!(Market::migrate_copy(&source, &source, key, &series, &plan).is_err());
    let mut incomplete = plan.clone();
    incomplete.data.pop();
    assert!(Market::migrate_copy(&source, &target, key, &series, &incomplete).is_err());
    assert!(!target.exists());
    drop(Market::migrate_copy(&source, &target, key, &series, &plan)?);
    assert!(Market::migrate_copy(&source, &target, key, &series, &plan).is_err());
    assert!(Archive::read(&target, key).is_err());
    let migrated = Market::open(&target)?;
    for s in &snapshots {
        let v = migrated.replay(key, s.batch)?;
        assert_eq!(v.decision, s.known);
        assert!(v
            .slots
            .iter()
            .all(|slot| slot.observation.as_ref().unwrap().confirmed.is_none()));
        let bars: Vec<_> = v.slots.iter().map(|slot| slot.adjusted.unwrap()).collect();
        assert_eq!(analyze(&bars)?, s.report);
    }
    drop(migrated);
    assert_eq!(std::fs::read(&source)?, original);
    assert_eq!(Archive::read(&source, key)?.replay(2)?, snapshots[1]);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}
