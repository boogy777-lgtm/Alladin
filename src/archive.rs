//! CLI M5 archive (v1). See [market] for multi-series input snapshots (v2).
pub mod market;
use crate::analysis::{Bar, Report};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::io::{BufRead, Error, ErrorKind};
use std::path::Path;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SCHEMA: &str = "
CREATE TABLE series(name TEXT NOT NULL);
CREATE TABLE editions(
    slot INTEGER NOT NULL, rev INTEGER NOT NULL, ts INTEGER NOT NULL, known INTEGER NOT NULL,
    o INTEGER NOT NULL,h INTEGER NOT NULL,l INTEGER NOT NULL,c INTEGER NOT NULL, volume INTEGER NOT NULL,
    batch INTEGER NOT NULL, PRIMARY KEY(slot,rev)
) WITHOUT ROWID;
CREATE TABLE checkpoints(
    batch INTEGER PRIMARY KEY, through_slot INTEGER NOT NULL, max_slot INTEGER NOT NULL,
    known INTEGER NOT NULL, state TEXT NOT NULL
);
PRAGMA application_id=1095517233;
PRAGMA user_version=1;";
const APP_ID: i64 = 1095517233;
pub const HEADER: &str = "slot\tts\tknown\trev\topen\thigh\tlow\tclose\tvolume";
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edition {
    pub slot: i64,
    pub known: i64,
    pub rev: i64,
    pub bar: Bar,
    pub volume: i64,
}
impl Edition {
    fn validate(self) -> Result<()> {
        let b = self.bar;
        if self.slot <= 0
            || self.rev <= 0
            || b.ts < 0
            || b.ts % 300 != 0
            || b.ts.checked_add(300).is_none_or(|end| self.known < end)
            || self.volume < 0
            || b.low > b.open.min(b.close)
            || b.high < b.open.max(b.close)
            || b.low.unsigned_abs() > 1_000_000_000_000
            || b.high.unsigned_abs() > 1_000_000_000_000
        {
            return Err(format!("invalid M5 bar at slot {}", self.slot).into());
        }
        Ok(())
    }
}
pub fn parse(input: impl BufRead) -> Result<Vec<Edition>> {
    let mut lines = input.lines();
    if lines.next().transpose()?.as_deref() != Some(HEADER) {
        return Err("unexpected TSV header".into());
    }
    let mut out = Vec::new();
    for (i, line) in lines.enumerate() {
        let line = line?;
        let fields = line
            .split('\t')
            .map(str::parse::<i64>)
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| format!("integer expected, line {}", i + 2))?;
        let [slot, ts, known, rev, open, high, low, close, volume] = fields[..] else {
            return Err(format!("9 fields expected, line {}", i + 2).into());
        };
        let row = Edition {
            slot,
            known,
            rev,
            bar: Bar {
                ts,
                open,
                high,
                low,
                close,
            },
            volume,
        };
        row.validate()?;
        out.push(row);
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub batch: i64,
    pub through: i64,
    pub max_slot: i64,
    pub known: i64,
    pub report: Report,
}
impl Snapshot {
    pub fn gap(&self) -> Option<i64> {
        (self.through < self.max_slot).then(|| self.through + 1)
    }
}
#[derive(Debug)]
pub struct Update {
    pub snapshot: Snapshot,
    pub inserted: usize,
    pub processed: usize,
    pub rebuilt: bool,
}
fn database_id(db: &Connection) -> Result<(i64, i64)> {
    let app = db.query_row("PRAGMA application_id", [], |row| row.get(0))?;
    let version = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if (app, version) == (0, 0)
        && db.query_row("SELECT count(*) FROM sqlite_master", [], |row| {
            row.get::<_, i64>(0)
        })? != 0
    {
        return Err("unidentified nonempty database".into());
    }
    Ok((app, version))
}

pub struct Archive(Connection);
impl Archive {
    pub fn open(path: impl AsRef<Path>, key: &str) -> Result<Self> {
        Self::attach(Connection::open(path)?, key)
    }
    pub fn read(path: impl AsRef<Path>, key: &str) -> Result<Self> {
        Self::attach(
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?,
            key,
        )
    }
    pub fn memory(key: &str) -> Result<Self> {
        Self::attach(Connection::open_in_memory()?, key)
    }
    fn attach(mut db: Connection, key: &str) -> Result<Self> {
        if key.is_empty()
            || key.len() > 128
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"@:.-_".contains(&b))
        {
            return Err("invalid series key".into());
        }
        let read_only = db.is_readonly("main")?;
        let tx = db.transaction_with_behavior(if read_only {
            TransactionBehavior::Deferred
        } else {
            TransactionBehavior::Immediate
        })?;
        let (app, version) = database_id(&tx)?;
        if !read_only && (app, version) == (0, 0) {
            tx.execute_batch(SCHEMA)?;
            tx.execute("INSERT INTO series VALUES (?)", [key])?;
        } else if app != APP_ID || version != 1 {
            return Err("foreign or unsupported database".into());
        } else if tx.query_row("SELECT name FROM series", [], |row| row.get::<_, String>(0))? != key
        {
            return Err("series mismatch".into());
        }
        tx.commit()?;
        Ok(Self(db))
    }
    pub fn latest(&self) -> Result<Snapshot> {
        load(&self.0, None)
    }
    /// Replay reads archived bars, ignoring the cached state. A later receipt can
    /// never enter an earlier batch, even when the vendor backdates its revision.
    pub fn replay(&self, batch: i64) -> Result<Snapshot> {
        let mut reference = load(&self.0, Some(batch))?;
        let saved = reference.clone();
        (reference.max_slot, reference.known) = self.0.query_row(
            "SELECT max(slot), max(known) FROM editions WHERE batch<=?",
            [batch],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        reference.through = 0;
        reference.report = Report::default();
        advance(&self.0, &mut reference)?;
        if saved != reference {
            return Err("checkpoint differs from replay".into());
        }
        Ok(reference)
    }
    pub fn sync(&mut self, rows: &[Edition]) -> Result<Update> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut s = load(&tx, None)?;
        let cutoff = s.known;
        let next = s.batch.checked_add(1).ok_or("batch overflow")?;
        let mut inserted = 0;
        let mut rebuilt = false;
        for &row in rows {
            row.validate()?;
            let b = row.bar;
            let prev = tx
                .prepare_cached("SELECT ts,o,h,l,c,volume FROM editions WHERE slot=? AND rev=?")?
                .query_row([row.slot, row.rev], |r| {
                    Ok([
                        r.get::<_, i64>(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ])
                })
                .optional()?;
            if let Some(old) = prev {
                if old != [b.ts, b.open, b.high, b.low, b.close, row.volume] {
                    return Err(format!("conflict slot {} revision {}", row.slot, row.rev).into());
                }
                continue;
            }
            if row.known < cutoff {
                return Err("receipt clock moved backwards".into());
            }
            let old = tx
                .prepare_cached(
                    "SELECT ts,rev FROM editions WHERE slot=? ORDER BY rev DESC LIMIT 1",
                )?
                .query_row([row.slot], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                })
                .optional()?;
            if let Some((ts, rev)) = old {
                if ts != b.ts {
                    return Err("revision changed opening time".into());
                }
                rebuilt |= row.slot <= s.through && row.rev > rev;
            } else {
                let before = tx
                    .prepare_cached(
                        "SELECT slot,ts FROM editions WHERE slot<? ORDER BY slot DESC LIMIT 1",
                    )?
                    .query_row([row.slot], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                    })
                    .optional()?;
                let after = tx
                    .prepare_cached(
                        "SELECT slot,ts FROM editions WHERE slot>? ORDER BY slot LIMIT 1",
                    )?
                    .query_row([row.slot], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                    })
                    .optional()?;
                // Scheduled closures may lengthen time between two slots, never shorten it.
                let (prev, start) = before.unwrap_or((1, 0));
                if (b.ts - start) / 300 < row.slot - prev
                    || b.ts < start
                    || after.is_some_and(|(slot, ts)| (ts - b.ts) / 300 < slot - row.slot)
                {
                    return Err("slot/time mismatch".into());
                }
            }
            tx.prepare_cached("INSERT INTO editions VALUES(?,?,?,?,?,?,?,?,?,?)")?
                .execute(params![
                    row.slot, row.rev, b.ts, row.known, b.open, b.high, b.low, b.close, row.volume,
                    next
                ])?;
            s.known = s.known.max(row.known);
            s.max_slot = s.max_slot.max(row.slot);
            inserted += 1;
        }
        if inserted == 0 {
            return Ok(Update {
                snapshot: s,
                inserted,
                processed: 0,
                rebuilt: false,
            });
        }
        s.batch = next;
        if rebuilt {
            s.through = 0;
            s.report = Report::default()
        }
        let processed = advance(&tx, &mut s)?;
        tx.execute(
            "INSERT INTO checkpoints VALUES(?,?,?,?,?)",
            params![
                next,
                s.through,
                s.max_slot,
                s.known,
                serde_json::to_string(&s.report)?
            ],
        )?;
        tx.commit()?;
        Ok(Update {
            snapshot: s,
            inserted,
            processed,
            rebuilt,
        })
    }
}
fn load(db: &Connection, batch: Option<i64>) -> Result<Snapshot> {
    let saved = db
        .query_row(
            "SELECT batch,through_slot,max_slot,known,state FROM checkpoints
         WHERE batch=COALESCE(?,(SELECT max(batch) FROM checkpoints))",
            [batch],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    match saved {
        Some((batch, through, max_slot, known, json)) => Ok(Snapshot {
            batch,
            through,
            max_slot,
            known,
            report: serde_json::from_str(&json)?,
        }),
        None if batch.is_none() => Ok(Snapshot {
            batch: 0,
            through: 0,
            max_slot: 0,
            known: 0,
            report: Report::default(),
        }),
        None => Err("unknown snapshot".into()),
    }
}
fn advance(db: &Connection, s: &mut Snapshot) -> Result<usize> {
    let mut q = db.prepare(
        "SELECT slot,ts,o,h,l,c FROM editions AS b
         WHERE b.slot>?1 AND b.batch<=?2
           AND b.rev=(SELECT max(rev) FROM editions WHERE slot=b.slot AND batch<=?2)
         ORDER BY b.slot",
    )?;
    let mut rows = q.query(params![s.through, s.batch])?;
    let mut processed = 0;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        if s.through.checked_add(1) != Some(id) {
            break;
        }
        let bar = Bar {
            ts: r.get(1)?,
            open: r.get(2)?,
            high: r.get(3)?,
            low: r.get(4)?,
            close: r.get(5)?,
        };
        s.report
            .push(bar)
            .map_err(|msg| Error::new(ErrorKind::InvalidData, msg))?;
        s.through = id;
        processed += 1;
    }
    Ok(processed)
}
