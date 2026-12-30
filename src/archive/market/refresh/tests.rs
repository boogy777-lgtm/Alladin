use super::*;
use std::{env, fs, process};

const START: i64 = 1_700_000_000;
const LATER: i64 = START + 86_400;
const PHASE: &str = "ALLADIN_P4_CHILD_PHASE";

pub(super) fn interrupt(db: &Connection, phase: &str) {
    if env::var(PHASE).as_deref() == Ok(phase) {
        db.cache_flush().unwrap();
        // Не исполнять Drop транзакции. Восстановление выполнит новый процесс.
        process::exit(97);
    }
}

fn temp(case: &str) -> std::path::PathBuf {
    env::temp_dir().join(format!("alladin-p4-{case}-{}.db", process::id()))
}

#[test]
fn process_exit_and_restart() -> Result<()> {
    let t = Gate::default().begin().unwrap();
    if env::var_os(PHASE).is_some() {
        let path = env::var_os("ALLADIN_P4_DB").unwrap();
        demo(path, LATER, &t)?;
        panic!("Не достигнута контрольная точка");
    }
    for phase in ["writing", "before", "after"] {
        let path = temp(phase);
        assert!(saved(&path)?.is_none());
        let old = demo(&path, START, &t)?;
        assert_eq!(old.bars, 288);
        let status = process::Command::new(env::current_exe()?)
            .arg("--exact")
            .arg("archive::market::refresh::tests::process_exit_and_restart")
            .env(PHASE, phase)
            .env("ALLADIN_P4_DB", &path)
            .status()?;
        assert_eq!(status.code(), Some(97));
        let recovered = saved(&path)?.unwrap();
        let new = demo(&path, LATER, &t)?;
        assert_eq!(new.batch, old.batch + 1);
        assert_eq!(new.bars, 576);
        assert_eq!(recovered, if phase == "after" { new.clone() } else { old });
        assert_eq!(saved(&path)?.unwrap(), new);
        let same = demo(&path, LATER + 1, &t)?;
        assert_eq!(
            same,
            Card {
                synced: LATER + 1,
                ..new
            }
        );
        let m = Market::open(&path)?;
        assert_eq!(m.replay(DEMO, 1)?.slots.len(), 288);
        assert_eq!(m.replay(DEMO, 2)?.slots.len(), 576);
        assert_eq!(
            m.0.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
            "ok"
        );
        drop(m);
        fs::remove_file(path)?;
    }
    Ok(())
}

#[test]
fn sqlite_full_keeps_previous_calculation_and_cursor() -> Result<()> {
    let path = temp("full");
    let t = Gate::default().begin().unwrap();
    let old = demo(&path, START, &t)?;
    let mut m = Market::open(&path)?;
    let pages: i64 = m.0.pragma_query_value(None, "page_count", |r| r.get(0))?;
    m.0.pragma_update(None, "max_page_count", pages)?;
    let error = update_demo(&mut m, LATER, &t).unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<rusqlite::Error>()
            .and_then(|e| e.sqlite_error_code()),
        Some(rusqlite::ErrorCode::DiskFull)
    );
    drop(m);
    assert_eq!(saved(&path)?.unwrap(), old);
    assert_eq!(demo(&path, LATER, &t)?.batch, old.batch + 1);
    fs::remove_file(path)?;
    Ok(())
}

#[test]
fn empty_file_after_interrupted_initial_creation_is_recoverable() -> Result<()> {
    let path = temp("empty");
    fs::File::create_new(&path)?;
    let result = saved(&path);
    fs::remove_file(path)?;
    assert_eq!(result?, None);
    Ok(())
}
