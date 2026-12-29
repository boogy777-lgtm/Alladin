//! Exercise the APK command's data path with the same core and no WebView.
#[path = "../mobile/src-tauri/src/demo.rs"]
mod demo;

use alladin::archive::{parse, Archive, Result};
use demo::{load, Action};
use std::process::Command;

#[test]
fn offline_selection_matches_cli_after_restart() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("alladin-mobile-{}", std::process::id()));
    let db = dir.join("demo-v1.db");
    assert_eq!(load(&dir, Action::Open)?, None);
    assert!(!db.exists());

    let original = load(&dir, Action::Import)?.unwrap();
    assert_eq!((original.batch, original.known), (2, 60900));
    assert_eq!((original.report.targets, original.candle.close), (1, 1015));
    assert_eq!(load(&dir, Action::Open)?.unwrap(), original);
    let corrected = load(&dir, serde_json::from_str(r#"{"select":3}"#)?)?.unwrap();
    assert_eq!((corrected.batch, corrected.known), (3, 60960));
    assert_eq!((corrected.report.stops, corrected.candle.close), (1, 992));
    assert_eq!(load(&dir, Action::Open)?.unwrap(), corrected);
    assert_eq!(load(&dir, Action::Import)?.unwrap(), corrected);
    assert_eq!(corrected.imported, original.imported);
    for card in [&original, &corrected] {
        let output = Command::new(env!("CARGO_BIN_EXE_alladin"))
            .arg("replay")
            .arg(&db)
            .arg("DEMO.M5")
            .arg(card.batch.to_string())
            .output()?;
        assert!(output.status.success());
        let cli = String::from_utf8(output.stdout)?;
        assert!(cli
            .lines()
            .next()
            .unwrap()
            .contains(&card.known.to_string()));
        assert_eq!(cli.lines().last().unwrap(), card.report.to_string());
    }
    assert_eq!(load(&dir, Action::Select(2))?.unwrap(), original);
    assert!(load(&dir, Action::Select(4)).is_err());
    assert_eq!(load(&dir, Action::Open)?.unwrap(), original);
    std::fs::remove_file(db)?;
    std::fs::remove_dir(dir)?;
    Ok(())
}

#[test]
fn partial_import_is_resumable_and_failed_replay_keeps_choice() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("alladin-partial-{}", std::process::id()));
    std::fs::create_dir(&dir)?;
    let db = dir.join("demo-v1.db");
    Archive::open(&db, "DEMO.M5")?.sync(&parse(&include_bytes!("../fixtures/base.tsv")[..])?)?;
    assert_eq!(load(&dir, Action::Open)?, None);
    let original = load(&dir, Action::Import)?.unwrap();
    rusqlite::Connection::open(&db)?.execute("UPDATE checkpoints SET known=0 WHERE batch=3", [])?;
    assert!(load(&dir, Action::Select(3)).is_err());
    assert_eq!(load(&dir, Action::Open)?.unwrap(), original);
    std::fs::remove_file(db)?;
    std::fs::remove_dir(dir)?;
    Ok(())
}
