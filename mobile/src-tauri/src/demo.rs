//! Offline P1. Only a complete, verified import can become the selected view.
use alladin::{
    analysis::{Bar, Report},
    archive::{parse, Archive, Result},
};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;

const FILES: [&[u8]; 3] = [
    include_bytes!("../../../fixtures/base.tsv"),
    include_bytes!("../../../fixtures/next.tsv"),
    include_bytes!("../../../fixtures/correction.tsv"),
];
const KEY: &str = "DEMO.M5";

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Open,
    Import,
    Select(u8),
}

#[derive(Debug, PartialEq, Serialize)]
pub struct Card {
    pub batch: u8,
    pub known: i64,
    pub imported: i64,
    pub candle: Bar,
    pub report: Report,
}

pub fn load(dir: &Path, action: Action) -> Result<Option<Card>> {
    let path = dir.join("demo-v1.db");
    if matches!(action, Action::Import) {
        std::fs::create_dir_all(dir)?;
        let mut archive = Archive::open(&path, KEY)?;
        // A restart between packets can safely repeat the same three imports.
        for file in FILES {
            archive.sync(&parse(file)?)?;
        }
    } else if !path.try_exists()? {
        return Ok(None);
    }

    let archive = Archive::read(&path, KEY)?;
    if archive.latest()?.batch != 3 {
        return Ok(None);
    }
    // A single row per installation. The clock describes import, never the model.
    let db = Connection::open(path)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS demo_view (
            id INTEGER PRIMARY KEY CHECK(id=1),
            batch INTEGER NOT NULL CHECK(batch IN (2,3)),
            imported INTEGER NOT NULL DEFAULT (unixepoch())
        )",
    )?;
    let saved: Option<u8> = db
        .query_row("SELECT batch FROM demo_view WHERE id=1", [], |row| {
            row.get(0)
        })
        .optional()?;
    let batch = match action {
        Action::Open if saved.is_none() => return Ok(None),
        Action::Import | Action::Open => saved.unwrap_or(2),
        Action::Select(n @ (2 | 3)) if saved.is_some() => n,
        Action::Select(_) => return Err("unavailable demo snapshot".into()),
    };
    let snapshot = archive.replay(batch.into())?;
    // The sample's final candle is the only row of next.tsv or correction.tsv.
    let rows = parse(FILES[usize::from(batch) - 1])?;
    let [last] = rows.as_slice() else {
        return Err("expected one demo candle".into());
    };
    if snapshot.known != last.known
        || snapshot.through != last.slot
        || snapshot.report.last_ts != Some(last.bar.ts)
        || snapshot.gap().is_some()
    {
        return Err("inconsistent demo snapshot".into());
    }
    if saved != Some(batch) {
        db.execute(
            "INSERT INTO demo_view(id,batch) VALUES(1,?)
             ON CONFLICT(id) DO UPDATE SET batch=excluded.batch",
            [batch],
        )?;
    }
    let imported = db.query_row("SELECT imported FROM demo_view WHERE id=1", [], |r| {
        r.get(0)
    })?;
    Ok(Some(Card {
        batch,
        known: snapshot.known,
        imported,
        candle: last.bar,
        report: snapshot.report,
    }))
}
