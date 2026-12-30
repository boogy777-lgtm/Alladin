//! Один вызов WebView — одна завершённая публикация в SQLite.
//! Результаты и решения неизменяемы. Факт присоединяется по учебной попытке.
mod risk;
use crate::{
    archive::{market::refresh::Ticket, Result},
    training,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Settings {
    enabled: bool,
    initial: i64,
    units: u32,
    cash: String,
    buy: String,
    sell: String,
    slip_buy: String,
    slip_sell: String,
    borrow: String,
    max_lots: Option<u64>,
    collateral: Option<String>,
    margin_bps: Option<u32>,
    available: Option<bool>,
    stress_price: String,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Open,
    Refresh,
    Select {
        key: String,
        lots: i64,
    },
    Apply {
        id: String,
        lots: i64,
        settings: Box<Settings>,
    },
    Save {
        id: String,
        choice: String,
    },
    Read {
        id: String,
    },
    Advance {
        id: String,
    },
    Restart {
        id: String,
    },
}

#[derive(Deserialize, Serialize)]
struct Card {
    id: String,
    key: String,
    revision: String,
    calculated: i64,
    lots: i64,
    settings: Settings,
    market: Value,
    value: Option<String>,
    options: Vec<Value>,
    cases: Vec<Value>,
}

#[derive(Default, Serialize)]
pub struct View {
    card: Option<Card>,
    progress: Option<Value>,
    choice: Option<String>,
    entries: Vec<Value>,
}

const SCHEMA:&str="
CREATE TABLE IF NOT EXISTS attempts(
    id INTEGER PRIMARY KEY, instrument TEXT NOT NULL, stage INTEGER NOT NULL, progress TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS cards(
    id INTEGER PRIMARY KEY, attempt INTEGER NOT NULL REFERENCES attempts(id),
    lots INTEGER NOT NULL, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS active(
    one INTEGER PRIMARY KEY CHECK(one=1), card INTEGER NOT NULL REFERENCES cards(id));
CREATE TABLE IF NOT EXISTS decisions(
    card INTEGER PRIMARY KEY REFERENCES cards(id), choice TEXT NOT NULL, saved INTEGER NOT NULL);";

struct Saved {
    attempt: i64,
    stage: u8,
    card: Card,
    progress: Value,
    choice: Option<String>,
}

fn read(db: &Connection, id: i64) -> Result<Saved> {
    let (attempt, stage, raw, progress, choice): (i64, u8, String, String, Option<String>) = db
        .query_row(
            "SELECT a.id,a.stage,c.body,a.progress,d.choice
         FROM cards c JOIN attempts a ON a.id=c.attempt LEFT JOIN decisions d ON d.card=c.id
         WHERE c.id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )?;
    Ok(Saved {
        attempt,
        stage,
        card: serde_json::from_str(&raw)?,
        progress: serde_json::from_str(&progress)?,
        choice,
    })
}

fn view(db: &Connection, id: i64) -> Result<View> {
    let row = read(db, id)?;
    let mut q = db.prepare(
        "SELECT d.card,a.instrument,c.lots,d.choice,d.saved,a.stage
         FROM decisions d JOIN cards c ON c.id=d.card JOIN attempts a ON a.id=c.attempt
         ORDER BY d.saved DESC,d.card DESC",
    )?;
    let entries = q
        .query_map([], |r| {
            Ok(json!({
                "id":r.get::<_,i64>(0)?.to_string(),"key":r.get::<_,String>(1)?,
                "lots":r.get::<_,i64>(2)?,"choice":r.get::<_,String>(3)?,
                "saved":r.get::<_,i64>(4)?,"stage":r.get::<_,u8>(5)?,
            }))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(View {
        card: Some(row.card),
        progress: Some(row.progress),
        choice: row.choice,
        entries,
    })
}

struct Session<'a> {
    db: &'a Connection,
    dir: &'a Path,
    now: i64,
    ticket: &'a Ticket,
}

impl Session<'_> {
    fn select(
        &self,
        key: String,
        lots: i64,
        settings: Option<Settings>,
        restart: bool,
    ) -> Result<i64> {
        if !matches!(key.as_str(), "SIM.A" | "SIM.B") {
            return Err("Неизвестный учебный инструмент".into());
        }
        let latest = self
            .db
            .query_row(
                "SELECT c.id FROM cards c JOIN attempts a ON a.id=c.attempt
             WHERE a.instrument=? ORDER BY c.id DESC LIMIT 1",
                [&key],
                |r| r.get(0),
            )
            .optional()?
            .map(|id| read(self.db, id))
            .transpose()?;
        let previous = latest.as_ref().map(|r| &r.card);
        let settings = settings
            .or_else(|| previous.map(|c| c.settings.clone()))
            .unwrap_or_default();
        let same = previous.filter(|c| c.settings == settings);
        if !restart {
            if let Some(c) = same.filter(|c| c.lots == lots) {
                return Ok(c.id.parse()?);
            }
        }
        let id: i64 = self
            .db
            .query_row("SELECT COALESCE(MAX(id),0)+1 FROM cards", [], |r| r.get(0))?;
        let current = latest.as_ref().filter(|_| !restart);
        let stage = current.map_or(0, |r| r.stage);
        let sample = training::prepare(self.dir, &key, stage, self.ticket)?;
        let mut card = Card {
            id: id.to_string(),
            key,
            revision: same.map_or_else(|| id.to_string(), |c| c.revision.clone()),
            calculated: self.now,
            lots,
            settings,
            market: Value::Null,
            value: None,
            options: vec![],
            cases: vec![],
        };
        card.evaluate(&sample)?;
        card.market = sample.market;
        let attempt = if let Some(row) = current {
            if row.card.market != card.market || row.progress != sample.progress {
                return Err("Изменился исходный срез".into());
            }
            row.attempt
        } else {
            self.db.execute(
                "INSERT INTO attempts VALUES(?,?,0,?)",
                params![id, card.key, serde_json::to_string(&sample.progress)?],
            )?;
            id
        };
        self.db.execute(
            "INSERT INTO cards VALUES(?,?,?,?)",
            params![id, attempt, lots, serde_json::to_string(&card)?],
        )?;
        Ok(id)
    }

    fn execute(&self, request: Request) -> Result<View> {
        let db = self.db;
        let active: Option<i64> = db
            .query_row("SELECT card FROM active", [], |r| r.get(0))
            .optional()?;
        let checked = |id: &str| {
            active
                .filter(|n| n.to_string() == id)
                .ok_or("Карточка уже изменилась")
        };
        let next = match request {
            Request::Open | Request::Refresh => {
                let Some(id) = active else {
                    return Ok(View::default());
                };
                if matches!(request, Request::Refresh) {
                    let row = read(db, id)?;
                    let sample =
                        training::prepare(self.dir, &row.card.key, row.stage, self.ticket)?;
                    if row.card.market != sample.market || row.progress != sample.progress {
                        return Err("Изменился исходный срез".into());
                    }
                }
                return view(db, id);
            }
            Request::Select { key, lots } => self.select(key, lots, None, false)?,
            Request::Apply { id, lots, settings } => {
                let row = read(db, checked(&id)?)?;
                self.select(row.card.key, lots, Some(*settings), false)?
            }
            Request::Restart { id } => {
                let row = read(db, checked(&id)?)?;
                if row.stage == 0 {
                    return Err("Попытка уже начата".into());
                }
                self.select(row.card.key, row.card.lots, None, true)?
            }
            Request::Save { id, choice } => {
                let id = checked(&id)?;
                let row = read(db, id)?;
                if let Some(saved) = row.choice {
                    if saved != choice {
                        return Err("Решение уже записано".into());
                    }
                    return view(db, id);
                }
                if row.stage > 0 {
                    return Err("Срок прогноза наступил. Начните новый пример".into());
                }
                if !row.card.options.iter().any(|o| o["side"] == choice) {
                    return Err("Нет такой альтернативы".into());
                }
                db.execute(
                    "INSERT INTO decisions VALUES(?,?,?)",
                    params![id, choice, self.now],
                )?;
                return view(db, id);
            }
            Request::Read { id } => return view(db, id.parse()?),
            Request::Advance { id } => {
                let id = id.parse()?;
                let row = read(db, id)?;
                if row.stage < 3 {
                    let stage = row.stage + 1;
                    let sample = training::prepare(self.dir, &row.card.key, stage, self.ticket)?;
                    if sample.market != row.card.market
                        || (row.progress["fact"] != Value::Null
                            && row.progress["fact"] != sample.progress["fact"])
                    {
                        return Err("Изменился исходный срез или подтверждённый факт".into());
                    }
                    db.execute(
                        "UPDATE attempts SET stage=?,progress=? WHERE id=?",
                        params![stage, serde_json::to_string(&sample.progress)?, row.attempt],
                    )?;
                }
                return view(db, id);
            }
        };
        if active != Some(next) {
            db.execute("INSERT OR REPLACE INTO active VALUES(1,?)", [next])?;
        }
        view(db, next)
    }
}

/// Команда Tauri и консольный стенд вызывают одну и ту же функцию.
/// Незавершённое пополнение архива не переключает сохранённую карточку.
pub fn run(dir: &Path, request: Request, now: i64, ticket: &Ticket) -> Result<View> {
    ticket.check()?;
    if !(0..=253_402_300_799).contains(&now) {
        return Err("Проверьте время устройства".into());
    }
    let path = dir.join("desk-v1.db");
    let reading = matches!(
        request,
        Request::Open | Request::Read { .. } | Request::Refresh
    );
    if reading && !path.try_exists()? {
        return Ok(View::default());
    }
    std::fs::create_dir_all(dir)?;
    let mut db = Connection::open(path)?;
    if reading && !db.table_exists(None, "active")? {
        return Ok(View::default());
    }
    let tx = db.transaction_with_behavior(if reading {
        TransactionBehavior::Deferred
    } else {
        TransactionBehavior::Immediate
    })?;
    if !reading {
        tx.execute_batch(SCHEMA)?;
    }
    let response = Session {
        db: &tx,
        dir,
        now,
        ticket,
    }
    .execute(request)?;
    ticket.check()?;
    tx.commit()?;
    Ok(response)
}
