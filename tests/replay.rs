use alladin::analysis::analyze;
use alladin::archive::{parse, Archive, Edition, Result, HEADER};

const KEY: &str = "DEMO.M5";
fn sample() -> (Vec<Edition>, Edition, Edition) {
    (
        parse(&include_bytes!("../fixtures/base.tsv")[..]).unwrap(),
        parse(&include_bytes!("../fixtures/next.tsv")[..]).unwrap()[0],
        parse(&include_bytes!("../fixtures/correction.tsv")[..]).unwrap()[0],
    )
}

#[test]
fn restart_and_historical_replay() -> Result<()> {
    let (base, next, fix) = sample();
    let dir = std::env::temp_dir().join(format!(
        "alladin-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos()
    ));
    std::fs::create_dir(&dir)?;
    let path = dir.join("series.db");
    assert!(Archive::read(&path, KEY).is_err());
    assert!(!path.exists());
    let first = Archive::open(&path, KEY)?.sync(&base)?;
    assert_eq!(
        (
            first.processed,
            first.snapshot.report.bounces,
            first.snapshot.report.targets
        ),
        (202, 1, 0)
    );
    let second = Archive::open(&path, KEY)?.sync(&[next])?;
    assert_eq!((second.processed, second.snapshot.report.targets), (1, 1));
    let third = Archive::open(&path, KEY)?.sync(&[fix])?;
    assert!(third.rebuilt);
    assert_eq!(
        (
            third.processed,
            third.snapshot.report.targets,
            third.snapshot.report.stops
        ),
        (203, 0, 1)
    );
    assert!(Archive::open(&path, "OTHER").is_err());
    let mut reader = Archive::read(&path, KEY)?;
    assert_eq!(reader.latest()?, third.snapshot);
    assert_eq!(reader.replay(1)?, first.snapshot);
    assert_eq!(reader.replay(2)?, second.snapshot);
    assert_eq!(reader.replay(3)?, third.snapshot);
    assert!(reader.replay(4).is_err());
    assert!(reader.sync(&[Edition { rev: 3, ..fix }]).is_err());
    drop(reader);
    let db = rusqlite::Connection::open(&path)?;
    db.execute("UPDATE checkpoints SET through_slot=0 WHERE batch=2", [])?;
    drop(db);
    assert!(Archive::read(&path, KEY)?.replay(2).is_err());
    std::fs::remove_file(&path)?;
    std::fs::remove_dir(dir)?;
    Ok(())
}

#[test]
fn gap_then_late_receipt() -> Result<()> {
    let (mut bars, next, _) = sample();
    let mut db = Archive::memory(KEY)?;
    let mut missing = bars.remove(199);
    bars.push(next);
    let before = db.sync(&bars)?;
    assert_eq!(before.snapshot.gap(), Some(200));
    assert_eq!(before.processed, 199);
    assert!(before.snapshot.report.ema200_microticks.is_none());
    assert!(db.sync(&[missing]).is_err());
    missing.known = next.known + 30;
    let after = db.sync(&[missing])?;
    assert_eq!(after.snapshot.gap(), None);
    assert_eq!((after.processed, after.snapshot.report.targets), (4, 1));
    assert_eq!(db.replay(1)?, before.snapshot);
    assert_eq!(db.replay(2)?, after.snapshot);
    Ok(())
}

#[test]
fn atomic_conflict_and_idempotence() -> Result<()> {
    let (base, next, fix) = sample();
    let mut db = Archive::memory(KEY)?;
    let before = db.sync(&base)?.snapshot;
    let conflict = Edition {
        volume: 0,
        known: next.known,
        ..base[0]
    };
    assert!(db.sync(&[next, conflict]).is_err());
    assert_eq!(db.latest()?, before);
    assert_eq!(db.sync(&[next])?.inserted, 1);
    let old = db.sync(&[fix])?.snapshot;
    let duplicate = db.sync(&[
        next,
        Edition {
            known: fix.known + 1,
            ..fix
        },
    ])?;
    assert_eq!(duplicate.snapshot, old);
    assert_eq!((duplicate.inserted, duplicate.processed), (0, 0));
    assert!(!duplicate.rebuilt);
    Ok(())
}

#[test]
fn late_lower_revision_never_wins() -> Result<()> {
    let (base, mut next, fix) = sample();
    let mut db = Archive::memory(KEY)?;
    db.sync(&base)?;
    let corrected = db.sync(&[fix])?.snapshot;
    next.known = fix.known + 300;
    let late = db.sync(&[next])?;
    assert_eq!(late.processed, 0);
    assert_eq!(late.snapshot.report, corrected.report);
    assert_eq!(db.replay(3)?, late.snapshot);
    Ok(())
}

#[test]
fn invalid_calendar_and_editions_do_not_advance() -> Result<()> {
    let (base, _, _) = sample();
    let mut db = Archive::memory(KEY)?;
    let row = base[0];
    let last = db.sync(&[row])?.snapshot;
    for invalid in [
        Edition { slot: 3, ..base[1] },
        Edition {
            rev: 2,
            slot: 1,
            ..base[1]
        },
        Edition {
            volume: -1,
            ..base[1]
        },
        Edition {
            known: 0,
            ..base[1]
        },
        Edition { rev: 0, ..base[1] },
        Edition {
            slot: i64::MAX,
            ..base[1]
        },
    ] {
        assert!(db.sync(&[invalid]).is_err());
        assert_eq!(db.latest()?, last);
    }
    assert!(parse("wrong header".as_bytes()).is_err());
    for line in [
        "1\t2",
        "na",
        "1\t0\t300\t1\t3\t2\t1\t1\t5",
        "1\t1\t301\t1\t1\t1\t1\t1\t0",
    ] {
        assert!(parse(format!("{HEADER}\n{line}").as_bytes()).is_err());
    }
    Ok(())
}

#[test]
fn partitions_and_permutations_match_full_run() -> Result<()> {
    let (mut history, next, fix) = sample();
    history.push(next);
    history.push(fix);
    let mut bars: Vec<_> = history[..202].iter().map(|r| r.bar).collect();
    bars.push(fix.bar);
    let expected = analyze(&bars)?;
    for seed in 1..=32_usize {
        let mut rows = history.clone();
        let mut db = Archive::memory(KEY)?;
        for i in 0..rows.len() {
            rows.swap(i, (i * 71 + seed * 127) % history.len());
        }
        // Receipt order is assigned by the importing batch, not by bar time.
        for (i, chunk) in rows.chunks_mut(7 + seed).enumerate() {
            for row in chunk.iter_mut() {
                row.known = fix.known + i as i64;
            }
            db.sync(chunk)?;
        }
        let last = db.latest()?;
        assert_eq!(last.report, expected);
        assert_eq!(db.replay(last.batch)?, last);
    }
    Ok(())
}
