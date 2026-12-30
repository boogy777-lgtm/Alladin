//! SQLite v2. Each commit records one decision across the supplied series.
//! All times are Unix seconds UTC. Calendar slots are explicit, half-open, and
//! already account for holidays, exchange breaks and shortened sessions.
pub mod engine;
pub mod refresh;
pub mod study;
mod trials;

use super::{database_id, Archive, Result, APP_ID};
use crate::analysis::Bar;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

const SCHEMA: &str = "
CREATE TABLE series(name TEXT PRIMARY KEY, spec TEXT NOT NULL UNIQUE);
CREATE TABLE cuts(batch INTEGER PRIMARY KEY, decision INTEGER NOT NULL);
CREATE TABLE versions(
    name TEXT NOT NULL, start INTEGER NOT NULL, rev INTEGER NOT NULL,
    confirmed INTEGER, received INTEGER NOT NULL, data TEXT NOT NULL, batch INTEGER NOT NULL,
    PRIMARY KEY(name,start,rev)
) WITHOUT ROWID;
PRAGMA application_id=1095517233;
PRAGMA user_version=2;";

// Trading windows always start at or after the Unix epoch.
const CALENDAR: i64 = -1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Series {
    pub source: String,
    pub venue: String,
    pub instrument: String,
    pub mode: String,
    pub period_seconds: i64,
    pub currency: String,
    pub calendar: String,
    pub adjustment: Adjustment,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Adjustment {
    Raw,
    ForwardSplit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    pub start: i64,
    pub end: i64,
    /// Price tick in millionths of the series currency.
    pub tick_micros: i64,
    /// Number of current units per base unit, e.g. 2 after a 2:1 split.
    pub units_per_base: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision<T> {
    pub rev: i64,
    /// None only for v1 observations, which did not record confirmation.
    pub confirmed: Option<i64>,
    pub received: i64,
    pub data: T,
}

pub type Calendar = Revision<Vec<Window>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candle {
    pub start: i64,
    pub end: i64,
    /// None marks a supplier withdrawal. Prices in millionths of the currency.
    pub quote: Option<Quote>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quote {
    pub ohlc: [i64; 4],
    pub volume: i64,
}

pub struct Packet<'a> {
    pub key: &'a str,
    pub series: &'a Series,
    pub calendar: Option<&'a Calendar>,
    pub observations: &'a [Revision<Candle>],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub batch: i64,
    pub decision: i64,
    pub series: Series,
    pub calendar: Calendar,
    /// Only closed trading windows. Missing and withdrawn quotes remain distinct.
    pub slots: Vec<Slot>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub window: Window,
    pub observation: Option<Revision<Candle>>,
    /// Millionths of the currency per base unit. Volume remains unadjusted.
    pub adjusted: Option<Bar>,
}

impl View {
    // Поля View открыты. Внешний срез мог сохранить цену предыдущей редакции
    // после отзыва, исправления исходной свечи или замены календаря.
    pub(crate) fn validate_slots(&self) -> Result<()> {
        validate_calendar(&self.series, &self.calendar.data)?;
        if self.calendar.rev <= 0 {
            return Err("invalid calendar revision".into());
        }
        for (i, slot) in self.slots.iter().enumerate() {
            if self.calendar.data.get(i) != Some(&slot.window) {
                return Err("slot outside calendar".into());
            }
            let expected = match &slot.observation {
                Some(r) if r.rev > 0 => r.data.adjust(slot.window)?,
                Some(_) => return Err("invalid candle revision".into()),
                None => None,
            };
            if expected != slot.adjusted {
                return Err("adjusted price does not match revision".into());
            }
        }
        Ok(())
    }
}

impl Candle {
    fn adjust(self, window: Window) -> Result<Option<Bar>> {
        if self.start != window.start || self.end != window.end {
            return Err("observation outside trading window".into());
        }
        let Some(Quote { mut ohlc, volume }) = self.quote else {
            return Ok(None);
        };
        for price in &mut ohlc {
            if *price % window.tick_micros != 0 {
                return Err("price off tick grid".into());
            }
            *price = price
                .checked_mul(window.units_per_base)
                .ok_or("split overflow")?;
        }
        let [open, high, low, close] = ohlc;
        if volume < 0 || low > open.min(close) || high < open.max(close) {
            return Err("invalid OHLC or volume".into());
        }
        Ok(Some(Bar {
            ts: self.start,
            open,
            high,
            low,
            close,
        }))
    }
}

fn validate_calendar(series: &Series, windows: &[Window]) -> Result<()> {
    let mut previous_end = 0;
    for w in windows {
        if w.start < previous_end
            || w.end <= w.start
            || w.end - w.start > series.period_seconds
            || w.tick_micros <= 0
            || w.units_per_base <= 0
            || (series.adjustment == Adjustment::Raw && w.units_per_base != 1)
        {
            return Err("invalid, unsorted or overlapping calendar".into());
        }
        previous_end = w.end;
    }
    Ok(())
}

pub struct Market(Connection);

impl Market {
    /// Pass ":memory:" for a disposable database. Opening v1 never upgrades it.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut db = Connection::open(path)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match database_id(&tx)? {
            (0, 0) => tx.execute_batch(SCHEMA)?,
            (APP_ID, 2) => (),
            _ => return Err("foreign or unsupported database".into()),
        }
        tx.commit()?;
        Ok(Self(db))
    }

    /// Import all v1 cuts into a new file, leaving the original available for
    /// rollback. The caller supplies the missing metadata and slot timetable.
    /// This is a reconstruction, not evidence that the timetable was known.
    pub fn migrate_copy(
        source: &Path,
        destination: &Path,
        key: &str,
        series: &Series,
        calendar: &Calendar,
    ) -> Result<Self> {
        if series.period_seconds != 300 {
            return Err("v1 requires M5".into());
        }
        let old = Archive::read(source, key)?;
        let _read = old.0.unchecked_transaction()?;
        let batches = old.latest()?.batch;
        if batches == 0 {
            return Err("no v1 cuts to import".into());
        }
        std::fs::File::create_new(destination)?;
        let migrate = || -> Result<Self> {
            let mut market = Self::open(destination)?;
            let tx = market.0.transaction()?;
            let mut query = old
                .0
                .prepare("SELECT slot,rev,ts,known,o,h,l,c,volume FROM editions WHERE batch=?")?;
            for batch in 1..=batches {
                let snapshot = old.replay(batch)?;
                let mut rows = query.query([batch])?;
                let mut observations = Vec::new();
                while let Some(row) = rows.next()? {
                    let slot = row.get::<_, usize>(0)?;
                    let window = calendar
                        .data
                        .get(slot.checked_sub(1).ok_or("invalid slot")?)
                        .ok_or("missing v1 slot")?;
                    let start: i64 = row.get(2)?;
                    if window.start != start || start.checked_add(300) != Some(window.end) {
                        return Err("v1 slot/time mismatch".into());
                    }
                    let mut ohlc = [0; 4];
                    for (i, p) in ohlc.iter_mut().enumerate() {
                        *p = row
                            .get::<_, i64>(i + 4)?
                            .checked_mul(window.tick_micros)
                            .ok_or("v1 price overflow")?;
                    }
                    observations.push(Revision {
                        rev: row.get(1)?,
                        confirmed: None,
                        received: row.get(3)?,
                        data: Candle {
                            start,
                            end: window.end,
                            quote: Some(Quote {
                                ohlc,
                                volume: row.get(8)?,
                            }),
                        },
                    });
                }
                let packet = Packet {
                    key,
                    series,
                    calendar: (batch == 1).then_some(calendar),
                    observations: &observations,
                };
                if append(&tx, snapshot.known, &[packet], true)? != batch {
                    return Err("v1 batch mismatch".into());
                }
            }
            tx.commit()?;
            Ok(market)
        };
        let result = migrate();
        if result.is_err() {
            std::fs::remove_file(destination)?;
        }
        result
    }

    /// Supply at most one packet per series in each call. Reject the entire
    /// batch on error. Repeating a successful call leaves the cut unchanged.
    pub fn sync(&mut self, decision: i64, packets: &[Packet<'_>]) -> Result<i64> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let batch = append(&tx, decision, packets, false)?;
        tx.commit()?;
        Ok(batch)
    }

    /// Явная фиксация времени решения при отказе поставщиков цен или между сессиями.
    /// Повтор того же момента не создаёт срез. Пустая поставка sync остаётся пустой.
    pub fn observe_at(&mut self, decision: i64) -> Result<i64> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (previous, cutoff) = last_cut(&tx)?;
        if previous != 0 && decision == cutoff {
            return Ok(previous);
        }
        let batch = previous.checked_add(1).ok_or("batch overflow")?;
        record_cut(&tx, batch, cutoff, decision)?;
        tx.commit()?;
        Ok(batch)
    }

    pub fn replay(&self, key: &str, batch: i64) -> Result<View> {
        view(&self.0, key, batch)
    }

    /// Окна планируемого горизонта без загрузки истории цен.
    pub(crate) fn calendar_at(&self, key: &str, batch: i64) -> Result<Calendar> {
        Ok(timeline(&self.0, key, batch)?.calendar)
    }

    /// Время общего среза известно даже при отказе обоих ценовых рядов.
    pub(crate) fn decision_at(&self, batch: i64) -> Result<i64> {
        cut_time(&self.0, batch)
    }

    /// Короткое окно контекста. Сохраняет пропуски и исходный момент решения,
    /// в том числе при выборке ряда со сдвигом по времени.
    pub(crate) fn tail(
        &self,
        key: &str,
        batch: i64,
        until: Option<i64>,
        count: usize,
    ) -> Result<Option<View>> {
        let mut v = match timeline(&self.0, key, batch) {
            Ok(v) => v,
            Err(e)
                if matches!(
                    e.downcast_ref::<rusqlite::Error>(),
                    Some(rusqlite::Error::QueryReturnedNoRows)
                ) =>
            {
                return Ok(None)
            }
            Err(e) => return Err(e),
        };
        let end = until.unwrap_or(v.decision).min(v.decision);
        let windows = &mut v.calendar.data;
        let n = windows.partition_point(|w| w.end <= end);
        // В контексте одновременно живут до трёх выборок. Не удерживаем
        // буфер полного расписания ради последних шести окон каждой из них.
        *windows = windows[n.saturating_sub(count)..n].to_vec();
        if let (Some(first), Some(last)) = (windows.first(), windows.last()) {
            let start = first.start;
            let end = last.end;
            read_range(&self.0, key, &mut v, start, end)?;
        }
        Ok(Some(v))
    }

    /// Last completed cut, also suitable for a point-in-time join across series.
    pub fn as_of(&self, decision: i64) -> Result<Option<i64>> {
        Ok(self.0.query_row(
            "SELECT max(batch) FROM cuts WHERE decision<=?",
            [decision],
            |r| r.get(0),
        )?)
    }
}

fn last_cut(db: &Connection) -> Result<(i64, i64)> {
    Ok(db
        .query_row(
            "SELECT batch, decision FROM cuts ORDER BY batch DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or((0, 0)))
}

fn record_cut(db: &Connection, batch: i64, cutoff: i64, decision: i64) -> Result<()> {
    if decision < cutoff {
        return Err("decision clock moved backwards".into());
    }
    db.execute("INSERT INTO cuts VALUES(?,?)", [batch, decision])?;
    Ok(())
}

fn append(db: &Connection, decision: i64, packets: &[Packet<'_>], legacy: bool) -> Result<i64> {
    let (previous, cutoff) = last_cut(db)?;
    let batch = previous.checked_add(1).ok_or("batch overflow")?;
    let mut changed = false;
    let mut seen = HashSet::with_capacity(packets.len());
    for packet in packets {
        if !seen.insert(packet.key) {
            return Err("duplicate series in one batch".into());
        }
        let Packet {
            key,
            series,
            calendar,
            observations,
        } = *packet;
        if [
            key,
            &series.source,
            &series.venue,
            &series.instrument,
            &series.mode,
            &series.currency,
            &series.calendar,
        ]
        .iter()
        .any(|field| field.trim().is_empty())
            || series.period_seconds <= 0
        {
            return Err("incomplete series identity".into());
        }
        let spec = serde_json::to_string(series)?;
        db.execute(
            "INSERT INTO series VALUES(?,?) ON CONFLICT(name) DO NOTHING",
            params![key, spec],
        )?;
        if db.query_row("SELECT spec FROM series WHERE name=?", [key], |r| {
            r.get::<_, String>(0)
        })? != spec
        {
            return Err("series mismatch".into());
        }
        if let Some(calendar) = calendar {
            validate_calendar(series, &calendar.data)?;
            if calendar.confirmed.is_none() {
                return Err("missing calendar confirmation".into());
            }
            changed |= insert(db, key, CALENDAR, calendar, batch, decision)?;
        }
        let active = schedule(db, key, batch, series)?;
        for observation in observations {
            let candle = observation.data;
            // An exact retry is already validated against its original grid.
            // New revisions stay private to this transaction until all checks pass.
            if !insert(db, key, candle.start, observation, batch, decision)? {
                continue;
            }
            let index = active
                .data
                .binary_search_by_key(&candle.start, |w| w.start)
                .map_err(|_| "unscheduled observation")?;
            candle.adjust(active.data[index])?;
            if observation.confirmed.is_none() && !legacy
                || observation.confirmed.unwrap_or(observation.received) < candle.end
            {
                return Err("observation not closed and confirmed".into());
            }
            changed = true;
        }
    }
    if !changed {
        return Ok(previous);
    }
    record_cut(db, batch, cutoff, decision)?;
    // A replacement calendar may not silently orphan or invalidate earlier quotes.
    for packet in packets.iter().filter(|p| p.calendar.is_some()) {
        view(db, packet.key, batch)?;
    }
    Ok(batch)
}

fn insert<T: Serialize>(
    db: &Connection,
    key: &str,
    start: i64,
    v: &Revision<T>,
    batch: i64,
    decision: i64,
) -> Result<bool> {
    if v.rev <= 0
        || v.received < 0
        || v.confirmed.is_some_and(|t| t < 0 || t > v.received)
        || v.received > decision
    {
        return Err("invalid revision or availability".into());
    }
    let data = serde_json::to_string(&v.data)?;
    let inserted =
        db.prepare_cached(
            "INSERT INTO versions VALUES(?,?,?,?,?,?,?) ON CONFLICT(name,start,rev) DO NOTHING",
        )?
        .execute(params![
            key,
            start,
            v.rev,
            v.confirmed,
            v.received,
            data,
            batch
        ])? != 0;
    if !inserted {
        let identical: bool = db
            .prepare_cached(
                "SELECT confirmed IS ?4 AND data=?5 FROM versions
             WHERE name=?1 AND start=?2 AND rev=?3",
            )?
            .query_row(params![key, start, v.rev, v.confirmed, data], |r| r.get(0))?;
        if !identical {
            return Err(format!("conflict {key} at {start}, revision {}", v.rev).into());
        }
    }
    Ok(inserted)
}

fn decode<T: DeserializeOwned>(row: &rusqlite::Row<'_>) -> Result<Revision<T>> {
    Ok(Revision {
        rev: row.get(0)?,
        confirmed: row.get(1)?,
        received: row.get(2)?,
        data: serde_json::from_str(&row.get::<_, String>(3)?)?,
    })
}

fn schedule(db: &Connection, key: &str, batch: i64, series: &Series) -> Result<Calendar> {
    let mut q = db.prepare_cached(
        "SELECT rev,confirmed,received,data FROM versions
         WHERE name=? AND start=? AND batch<=? ORDER BY rev DESC LIMIT 1",
    )?;
    let mut rows = q.query(params![key, CALENDAR, batch])?;
    let calendar: Calendar = decode(rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?)?;
    validate_calendar(series, &calendar.data)?;
    Ok(calendar)
}

fn view(db: &Connection, key: &str, batch: i64) -> Result<View> {
    let mut result = timeline(db, key, batch)?;
    load_quotes(db, key, &mut result, 0)?;
    Ok(result)
}

fn cut_time(db: &Connection, batch: i64) -> Result<i64> {
    Ok(
        db.query_row("SELECT decision FROM cuts WHERE batch=?", [batch], |r| {
            r.get(0)
        })?,
    )
}

fn timeline(db: &Connection, key: &str, batch: i64) -> Result<View> {
    let decision = cut_time(db, batch)?;
    let spec = db.query_row("SELECT spec FROM series WHERE name=?", [key], |r| {
        r.get::<_, String>(0)
    })?;
    let series = serde_json::from_str(&spec)?;
    let calendar = schedule(db, key, batch, &series)?;
    Ok(View {
        batch,
        decision,
        series,
        calendar,
        slots: Vec::new(),
    })
}

// The caller holds a verified checkpoint for every slot before "from".
// Keep the planned future windows, which determine when each group closes.
fn load_quotes(db: &Connection, key: &str, target: &mut View, from: usize) -> Result<()> {
    target.calendar.data.drain(..from);
    let start = if from == 0 {
        0
    } else if let Some(first) = target.calendar.data.first() {
        first.start
    } else {
        return Ok(());
    };
    // У закрытой свечи start < end <= decision. Не сканируем хвост
    // будущих редакций при последовательном воспроизведении старых срезов.
    read_range(db, key, target, start, target.decision)
}

fn read_range(db: &Connection, key: &str, target: &mut View, start: i64, end: i64) -> Result<()> {
    let mut slots: Vec<_> = target
        .calendar
        .data
        .iter()
        .take_while(|w| w.end <= target.decision)
        .map(|&window| Slot {
            window,
            observation: None,
            adjusted: None,
        })
        .collect();
    let mut q = db.prepare(LATEST)?;
    let mut rows = q.query(params![key, target.batch, start, end])?;
    while let Some(row) = rows.next()? {
        let observation: Revision<Candle> = decode(row)?;
        let index = slots
            .binary_search_by_key(&observation.data.start, |s| s.window.start)
            .map_err(|_| "calendar no longer covers an observation")?;
        slots[index].adjusted = observation.data.adjust(slots[index].window)?;
        slots[index].observation = Some(observation);
    }
    target.slots = slots;
    Ok(())
}

// Для единственного MAX SQLite берёт остальные поля из той же строки.
// PK (name,start,rev) гарантирует единственность максимума в группе.
// Выбираем редакции за один проход по диапазону без подзапроса на каждую свечу.
const LATEST: &str = "SELECT max(rev),confirmed,received,data FROM versions
    WHERE name=?1 AND start>=?3 AND start<?4 AND batch<=?2
    GROUP BY start ORDER BY start";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_context_views_release_the_full_calendar_buffer() -> Result<()> {
        let mut m = Market::open(":memory:")?;
        let series = Series {
            source: "SIM".into(),
            venue: "TEST".into(),
            instrument: "A".into(),
            mode: "REG".into(),
            period_seconds: 300,
            currency: "RUB".into(),
            calendar: "UTC".into(),
            adjustment: Adjustment::Raw,
        };
        let calendar = Calendar {
            rev: 1,
            confirmed: Some(0),
            received: 0,
            data: (0..20_100)
                .map(|i| Window {
                    start: i * 300,
                    end: (i + 1) * 300,
                    tick_micros: 1,
                    units_per_base: 1,
                })
                .collect(),
        };
        let batch = m.sync(
            20_100 * 300,
            &[Packet {
                key: "A",
                series: &series,
                calendar: Some(&calendar),
                observations: &[],
            }],
        )?;
        for end in [0, 3, 20_099, 20_100] {
            let v = m.tail("A", batch, Some(end * 300), 6)?.unwrap();
            let n = end as usize;
            assert_eq!(v.calendar.data, calendar.data[n.saturating_sub(6)..n]);
            assert_eq!(v.slots.len(), n.min(6));
            let capacity = v.calendar.data.capacity();
            println!("end={end}, capacity={capacity}");
            assert!(capacity <= 6);
        }
        Ok(())
    }
}
