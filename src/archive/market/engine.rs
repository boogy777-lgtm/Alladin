//! Один расчёт на фиксированном срезе. План, результат и контрольные точки
//! фиксируются вместе. История котировок остаётся доступной для полного повтора.
use super::{load_quotes, timeline, Adjustment, Market, Result, View};
use crate::{
    analysis::Ema,
    frames::{aggregate_checked, Frame},
    plan::{Node, Plan},
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};

pub(super) const TABLES: &str = "
CREATE TABLE IF NOT EXISTS plans(version INTEGER PRIMARY KEY, config TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS active_plan(
    id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL,
    previous INTEGER, batch INTEGER NOT NULL, snapshot TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS ema_points(
    instance TEXT NOT NULL, batch INTEGER NOT NULL, state TEXT NOT NULL, checksum INTEGER NOT NULL,
    PRIMARY KEY(instance,batch)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS changed_slots ON versions(name,batch,start);";

/// Миллионные доли цены архива (10⁻¹² единицы валюты на базовую единицу).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Ready(i128),
    Warmup { bars: u64, period: u32 },
    Gap { start: i64 },
    Blocked(String),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub currency: String,
    pub adjustment: Adjustment,
    pub closed: Option<i64>,
    pub known: Option<i64>,
    pub value: Value,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u64,
    pub batch: i64,
    pub decision: i64,
    pub calendars: BTreeMap<String, i64>,
    pub outputs: BTreeMap<String, Reading>,
}

#[derive(Debug)]
pub struct Run {
    pub snapshot: Snapshot,
    /// Сколько исходных окон прочитано и сколько раз вызван каждый блок EMA.
    pub slots_read: usize,
    pub steps: BTreeMap<String, usize>,
}

pub(super) enum Change<'a> {
    Activate(&'a Plan),
    Continue,
    Rollback,
}

impl Market {
    /// Независимый полный проход без чтения и записи контрольных точек.
    pub fn evaluate(&self, plan: &Plan, batch: i64) -> Result<Snapshot> {
        Ok(calculate(&self.0, plan, batch, false, None)?.snapshot)
    }

    pub fn activate(&mut self, plan: &Plan, batch: i64) -> Result<Run> {
        self.apply(Change::Activate(plan), batch)
    }

    pub fn run(&mut self, batch: i64) -> Result<Run> {
        self.apply(Change::Continue, batch)
    }

    /// Предыдущие настройки применяются к указанному срезу, включая новые данные.
    pub fn rollback(&mut self, batch: i64) -> Result<Run> {
        self.apply(Change::Rollback, batch)
    }

    /// Последний опубликованный расчёт без повторного чтения рядов.
    pub fn current(&self) -> Result<Option<Snapshot>> {
        if !self.0.table_exists(None, "active_plan")? {
            return Ok(None);
        }
        let raw: Option<String> = self
            .0
            .query_row("SELECT snapshot FROM active_plan WHERE id=1", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(raw.map(|s| serde_json::from_str(&s)).transpose()?)
    }

    fn apply(&mut self, change: Change<'_>, batch: i64) -> Result<Run> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let run = Self::apply_in(&tx, change, batch, None)?;
        tx.commit()?;
        Ok(run)
    }

    // P4 фиксирует версии, рабочий план и расчёт в одной транзакции.
    pub(super) fn apply_in(
        tx: &Connection,
        change: Change<'_>,
        batch: i64,
        extension: Option<(&str, i64)>,
    ) -> Result<Run> {
        tx.execute_batch(TABLES)?;
        let saved: Option<(u64, Option<u64>, i64)> = tx
            .query_row(
                "SELECT version,previous,batch FROM active_plan WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if saved.is_some_and(|(_, _, old)| old > batch) {
            return Err("cannot publish an older cut; use evaluate".into());
        }
        let active = saved.map(|s| s.0);
        let previous = saved.and_then(|s| s.1);
        let version = match change {
            Change::Activate(plan) => {
                let json = serde_json::to_string(plan)?;
                tx.execute(
                    "INSERT INTO plans VALUES(?,?) ON CONFLICT(version) DO NOTHING",
                    params![plan.version, json],
                )?;
                plan.version
            }
            Change::Continue => active.ok_or("no active plan")?,
            Change::Rollback => previous.ok_or("no previous plan")?,
        };
        let json: String =
            tx.query_row("SELECT config FROM plans WHERE version=?", [version], |r| {
                r.get(0)
            })?;
        let plan: Plan = serde_json::from_str(&json)?;
        if plan.version != version
            || matches!(change,Change::Activate(candidate) if candidate != &plan)
        {
            return Err("plan version already assigned".into());
        }
        let run = calculate(tx, &plan, batch, true, extension)?;
        let undo = if active == Some(version) {
            previous
        } else {
            active
        };
        tx.execute(
            "INSERT OR REPLACE INTO active_plan VALUES(1,?,?,?,?)",
            params![version, undo, batch, serde_json::to_string(&run.snapshot)?],
        )?;
        Ok(run)
    }
}

#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    consumed: usize,
    through: i64,
    closed: Option<i64>,
    known: Option<i64>,
    ema: Ema,
}

struct Block<'a> {
    id: &'a str,
    period: u32,
    instance: String,
    state: State,
}

struct Source<'a> {
    view: View,
    frames: Vec<(Frame, Vec<Block<'a>>)>,
}

// Защита кэша от случайной порчи. Если алгоритм стандартной библиотеки
// изменится, прежние точки будут пропущены и ядро повторит расчёт.
fn checksum(instance: &str, batch: i64, raw: &str) -> i64 {
    let mut hasher = DefaultHasher::new();
    (instance, batch, raw).hash(&mut hasher);
    hasher.finish() as i64
}

// При исправлении возвращаемся к последней точке до первого изменённого окна.
// Пропуски и незавершённые группы никогда не входят в сохранённый префикс.
fn restore(db: &Connection, key: &str, view: &View, instance: &str, period: u32) -> Result<State> {
    Ok(load_point(db, key, view, instance, |state: &State| {
        if !state.ema.valid_for(period)
            || state.ema.count() > state.consumed as u64
            || (state.ema.count() == 0) != state.closed.is_none()
            || state.closed.is_some() != state.known.is_some()
            || state.closed > Some(state.through)
            || state.known < state.closed
            || state.known > Some(view.decision)
        {
            return None;
        }
        Some((state.consumed, state.through))
    })?
    .unwrap_or_default())
}

// Таблица схемы 2 хранит непрозрачный JSON. Префикс instance разделяет
// версии алгоритмов и не даёт прочитать состояние одного блока как другое.
pub(super) fn load_point<T: serde::de::DeserializeOwned>(
    db: &Connection,
    key: &str,
    view: &View,
    instance: &str,
    cursor: impl Fn(&T) -> Option<(usize, i64)>,
) -> Result<Option<T>> {
    let mut q = db.prepare_cached(
        "SELECT batch,state,checksum FROM ema_points WHERE instance=? AND batch<=? ORDER BY batch DESC",
    )?;
    let mut rows = q.query(params![instance, view.batch])?;
    while let Some(row) = rows.next()? {
        let batch: i64 = row.get(0)?;
        let (Ok(raw), Ok(stored)) = (row.get_ref(1)?.as_str(), row.get::<_, i64>(2)) else {
            continue;
        };
        if stored != checksum(instance, batch, raw) {
            continue;
        }
        let Ok(state) = serde_json::from_str::<T>(raw) else {
            continue;
        };
        let Some((consumed, through)) = cursor(&state) else {
            continue;
        };
        if consumed == 0
            || consumed > view.calendar.data.len()
            || view.calendar.data[consumed - 1].end != through
            || through > view.decision
        {
            continue;
        }
        let changed: bool = db
            .prepare_cached(
                "SELECT EXISTS(
                  SELECT 1 FROM versions v WHERE v.name=?1 AND v.batch>?2 AND v.batch<=?3
                  AND v.start>=0 AND v.start<?4 AND NOT EXISTS (
                     SELECT 1 FROM versions old WHERE old.name=v.name AND old.start=v.start
                     AND old.batch<=?2 AND old.rev>v.rev))",
            )?
            .query_row(params![key, batch, view.batch, through], |r| r.get(0))?;
        if !changed {
            return Ok(Some(state));
        }
    }
    Ok(None)
}

pub(super) fn save_point(
    db: &Connection,
    instance: &str,
    batch: i64,
    state: &impl Serialize,
) -> Result<()> {
    let raw = serde_json::to_string(state)?;
    let sum = checksum(instance, batch, &raw);
    db.prepare_cached("INSERT OR REPLACE INTO ema_points VALUES(?,?,?,?)")?
        .execute(params![instance, batch, raw, sum])?;
    Ok(())
}

fn calculate(
    db: &Connection,
    plan: &Plan,
    batch: i64,
    cache: bool,
    extension: Option<(&str, i64)>,
) -> Result<Run> {
    let order = plan.order()?;
    let decision = db.query_row("SELECT decision FROM cuts WHERE batch=?", [batch], |r| {
        r.get(0)
    })?;
    let mut run = Run {
        snapshot: Snapshot {
            version: plan.version,
            batch,
            decision,
            calendars: BTreeMap::new(),
            outputs: BTreeMap::new(),
        },
        slots_read: 0,
        steps: BTreeMap::new(),
    };
    let mut consumers: HashMap<&str, Vec<(&str, u32)>> = HashMap::new();
    for node in &plan.nodes {
        if let Node::Ema {
            id, input, period, ..
        } = node
        {
            consumers.entry(input).or_default().push((id, *period));
        }
    }

    let mut sources: BTreeMap<&str, Source> = BTreeMap::new();
    for node in &plan.nodes {
        let Node::Bars {
            id,
            key,
            currency,
            frame,
        } = node
        else {
            continue;
        };
        let source = match sources.entry(key) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => e.insert(Source {
                view: timeline(db, key, batch)?,
                frames: Vec::new(),
            }),
        };
        if &source.view.series.currency != currency {
            return Err(format!("archive currency mismatch at {id}").into());
        }
        let frame = frame.canonical()?;
        let mut blocks = Vec::new();
        for &(name, period) in &consumers[id.as_str()] {
            // Версия арифметики, неизменяемый ключ ряда, сетка, версия календаря и период.
            let identity = |rev| serde_json::to_string(&("ema/1", key, frame, rev, period));
            let calendar = &source.view.calendar;
            let instance = identity(calendar.rev)?;
            let state = if let Some((_, old)) =
                extension.filter(|(k, _)| *k == key && frame == Frame::Native)
            {
                // P4 удостоверил точное продление расписания. У Native добавление
                // окон не меняет ни одну группу. Поправки цен проверяет restore.
                let mut state = restore(db, key, &source.view, &identity(old)?, period)?;
                if let Some(known) = &mut state.known {
                    *known = (*known).max(calendar.received);
                    save_point(db, &instance, batch, &state)?;
                }
                state
            } else if cache {
                restore(db, key, &source.view, &instance, period)?
            } else {
                State::default()
            };
            blocks.push(Block {
                id: name,
                period,
                instance,
                state,
            });
        }
        source.frames.push((frame, blocks));
    }
    for (key, source) in sources {
        process_source(db, key, source, cache, &mut run)?;
    }
    for index in order {
        if let Node::Difference {
            id,
            currency,
            left,
            right,
        } = &plan.nodes[index]
        {
            let outputs = &mut run.snapshot.outputs;
            let a = &outputs[left];
            let b = &outputs[right];
            if a.adjustment != b.adjustment {
                return Err(format!("incompatible adjustments at {id}").into());
            }
            let value = match (&a.value, &b.value) {
                (Value::Ready(x), Value::Ready(y)) => {
                    Value::Ready(x.checked_sub(*y).ok_or("difference overflow")?)
                }
                (Value::Ready(_), _) => Value::Blocked(right.clone()),
                _ => Value::Blocked(left.clone()),
            };
            outputs.insert(
                id.clone(),
                Reading {
                    value,
                    currency: currency.clone(),
                    adjustment: a.adjustment,
                    closed: a.closed.max(b.closed),
                    known: a.known.max(b.known),
                },
            );
        }
    }
    Ok(run)
}

fn process_source(
    db: &Connection,
    key: &str,
    mut source: Source<'_>,
    cache: bool,
    run: &mut Run,
) -> Result<()> {
    let view = &mut source.view;
    run.snapshot
        .calendars
        .insert(key.to_owned(), view.calendar.rev);
    // Общий хвост ряда читается один раз, общий интервал строится один раз.
    let offset = source
        .frames
        .iter()
        .flat_map(|(_, blocks)| blocks.iter())
        .map(|b| b.state.consumed)
        .min()
        .ok_or("no EMA configured")?;
    load_quotes(db, key, view, offset)?;
    run.slots_read += view.slots.len();
    for (frame, blocks) in source.frames {
        let from = blocks
            .iter()
            .map(|b| b.state.consumed)
            .min()
            .ok_or("unused frame")?;
        let bars = aggregate_checked(view, frame, from - offset)?;
        for Block {
            id,
            period,
            instance,
            mut state,
        } in blocks
        {
            let start = bars.values.partition_point(|bar| bar.end <= state.through);
            run.steps.insert(id.to_owned(), bars.values.len() - start);
            for bar in &bars.values[start..] {
                state.ema.push(period, bar.bar.close)?;
                state.closed = Some(bar.end);
                state.known = state.known.max(Some(bar.known));
            }
            if cache && offset + bars.consumed > state.consumed {
                state.consumed = offset + bars.consumed;
                state.through = view.calendar.data[bars.consumed - 1].end;
                save_point(db, &instance, view.batch, &state)?;
            }
            let value = match (bars.gap, state.ema.value()) {
                (Some(start), _) => Value::Gap { start },
                (_, Some(value)) => Value::Ready(value),
                _ => Value::Warmup {
                    bars: state.ema.count(),
                    period,
                },
            };
            run.snapshot.outputs.insert(
                id.to_owned(),
                Reading {
                    currency: view.series.currency.clone(),
                    adjustment: view.series.adjustment,
                    closed: state.closed,
                    // Пропуск или отзыв виден на срезе, а не при последнем закрытии.
                    // Контрольная точка хранит только время пригодного префикса.
                    known: if bars.gap.is_some() {
                        Some(view.decision)
                    } else {
                        state.known
                    },
                    value,
                },
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::StatementStatus;

    #[test]
    fn latest_quotes_do_not_rescan_the_whole_batch_for_each_window() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(super::super::SCHEMA)?;
        db.execute_batch(TABLES)?;
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<1023)
            INSERT INTO versions SELECT 'A',i,1,i,i,'old',1 FROM n;
            INSERT INTO versions VALUES('A',1,3,2000,2001,'selected',2),
                ('A',1,2,2100,2101,'late',3),('A',1,4,2200,2201,'future',4);",
        )?;
        let steps = |end: i64| -> Result<i32> {
            let mut statement = db.prepare(super::super::LATEST)?;
            let mut rows = statement.query(params!["A", 3, 0, end])?;
            let mut count = 0;
            while let Some(row) = rows.next()? {
                if count == 1 {
                    assert_eq!(
                        (
                            row.get::<_, i64>(0)?,
                            row.get::<_, i64>(1)?,
                            row.get::<_, i64>(2)?
                        ),
                        (3, 2000, 2001)
                    );
                    assert_eq!(row.get::<_, String>(3)?, "selected");
                }
                count += 1;
            }
            assert_eq!(count, end);
            drop(rows);
            Ok(statement.get_status(StatementStatus::VmStep))
        };
        let full = steps(1024)?;
        let tail = steps(8)?;
        println!("SQLite VM: full={full}, tail={tail}");
        // Проверяем работу виртуальной машины SQLite, без порога по времени процессора.
        assert!(
            full < 150 * 1024 && tail < 150 * 16,
            "full={full}, tail={tail}"
        );
        Ok(())
    }
}
