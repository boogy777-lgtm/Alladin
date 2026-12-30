//! Обновление при открытии. Часы, календарь и журнал редакций задаёт вызывающий код.
//! Внутри нет фоновой очереди, ожиданий, сети и доступа к счёту.
use super::{
    append, database_id, engine, last_cut, schedule, validate_calendar, Adjustment, Calendar,
    Candle, Connection, Market, Packet, Quote, Result, Revision, Series, Window, APP_ID,
};
use crate::{
    frames::Frame,
    plan::{Node, Plan},
};
use rusqlite::{params, OpenFlags, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{
        atomic::{AtomicU8, Ordering::SeqCst},
        Arc,
    },
};

const BUSY: u8 = 1;
const CLOSED: u8 = 2;
const CANCEL: u8 = 4;

/// Один экземпляр на экран. Повторный запуск присоединяется к уже идущему
/// обновлению экрана. Отмена не освобождает место до выхода обработчика.
#[derive(Default)]
pub struct Gate(Arc<AtomicU8>);
pub struct Ticket(Arc<AtomicU8>);

impl Gate {
    pub fn begin(&self) -> Option<Ticket> {
        self.0.compare_exchange(0, BUSY, SeqCst, SeqCst).ok()?;
        Some(Ticket(self.0.clone()))
    }
    pub fn cancel(&self) {
        let _ = self.0.compare_exchange(BUSY, BUSY | CANCEL, SeqCst, SeqCst);
    }
    pub fn close(&self) {
        let _ = self.0.try_update(SeqCst, SeqCst, |s| {
            Some(if s & BUSY == 0 {
                CLOSED
            } else {
                BUSY | CANCEL | CLOSED
            })
        });
    }
    pub fn open(&self) {
        self.0.fetch_and(!CLOSED, SeqCst);
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        self.0.fetch_and(CLOSED, SeqCst);
    }
}
impl Ticket {
    pub fn check(&self) -> Result<()> {
        if self.0.load(SeqCst) != BUSY {
            return Err("Обновление отменено".into());
        }
        Ok(())
    }
}

/// Журнал имитатора. Интервалы в секундах UTC, правая граница не входит.
#[derive(Debug, PartialEq, Eq)]
pub enum Request {
    Session,
    Permissions,
    Bars { start: i64, end: i64 },
}

#[derive(Clone, Copy, Debug)]
pub enum Reply {
    Ok,
    Offline,
    Timeout,
    Http(u16),
    RetryAfter(u32),
    Duplicate,
    Partial,
}

/// Сценарий Finam полностью локален. Источник передаёт расписание, список
/// исправленных времён и только запрошенные страницы закрытых свечей.
pub struct Finam<'a> {
    series: &'a Series,
    calendar: &'a Calendar,
    observations: &'a [Revision<Candle>],
    pub replies: VecDeque<Reply>,
    pub requests: Vec<Request>,
    pub read_only: bool,
    pub waited_seconds: u32,
}

impl<'a> Finam<'a> {
    pub fn new(
        series: &'a Series,
        calendar: &'a Calendar,
        observations: &'a [Revision<Candle>],
    ) -> Self {
        Self {
            series,
            calendar,
            observations,
            replies: VecDeque::new(),
            requests: vec![],
            read_only: true,
            waited_seconds: 0,
        }
    }

    fn session(&mut self, ticket: &Ticket) -> Result<()> {
        ticket.check()?;
        self.requests.push(Request::Session);
        self.requests.push(Request::Permissions);
        if !self.read_only {
            return Err("Нет подтверждения прав на просмотр".into());
        }
        Ok(())
    }

    fn pages(
        &mut self,
        windows: &[Window],
        available: &BTreeMap<i64, &Revision<Candle>>,
        ticket: &Ticket,
    ) -> Result<Vec<Revision<Candle>>> {
        let mut rows = Vec::with_capacity(windows.len());
        if windows.is_empty() {
            return Ok(rows);
        }
        self.session(ticket)?;
        let mut remaining = windows;
        let mut renewed = false;
        let mut budget = 5;
        while let Some(first) = remaining.first() {
            let mut n = 1;
            while n < remaining.len().min(128) && remaining[n].start == remaining[n - 1].end {
                n += 1;
            }
            ticket.check()?;
            self.requests.push(Request::Bars {
                start: first.start,
                end: remaining[n - 1].end,
            });
            match self.replies.pop_front().unwrap_or(Reply::Ok) {
                reply @ (Reply::Ok | Reply::Duplicate | Reply::Partial) => {
                    let count = if matches!(reply, Reply::Partial) {
                        n - 1
                    } else {
                        n
                    };
                    for w in &remaining[..count] {
                        let row = *available
                            .get(&w.start)
                            .ok_or_else(|| format!("Нет закрытой свечи с {}", w.start))?;
                        if row.rev < 1
                            || row.confirmed.is_none_or(|t| t < w.end || t > row.received)
                            || row.data.quote.is_none()
                        {
                            return Err("Нет подтверждённой цены".into());
                        }
                        row.data.adjust(*w)?;
                        rows.push(row.clone());
                        if matches!(reply, Reply::Duplicate) {
                            rows.push(row.clone());
                        }
                    }
                    remaining = &remaining[n..];
                }
                Reply::Http(401) if !renewed => {
                    renewed = true;
                    self.session(ticket)?;
                }
                Reply::RetryAfter(seconds) if seconds > 0 && seconds <= budget => {
                    budget -= seconds;
                    self.waited_seconds += seconds;
                }
                Reply::RetryAfter(seconds) => {
                    return Err(
                        format!("HTTP 429. Повтор через {seconds} с, ожидание прекращено").into(),
                    )
                }
                Reply::Http(code) => return Err(format!("Имитатор вернул HTTP {code}").into()),
                Reply::Offline => return Err("Нет сети".into()),
                Reply::Timeout => return Err("Превышено время ожидания".into()),
            }
        }
        rows.dedup_by_key(|row| row.data.start);
        if rows.len() != windows.len() {
            return Err("Неполная страница истории".into());
        }
        Ok(rows)
    }
}

const STATE: &str = "CREATE TABLE IF NOT EXISTS refresh_state(
    name TEXT PRIMARY KEY, batch INTEGER NOT NULL, synced INTEGER NOT NULL,
    closed INTEGER NOT NULL, bars INTEGER NOT NULL)";

fn index(rows: &[Revision<Candle>], at: i64) -> Result<BTreeMap<i64, &Revision<Candle>>> {
    let mut by_start = BTreeMap::new();
    // Включая старые дубли: последующая поправка не скрывает конфликт
    // двух версий с одним номером. Первая доставка задаёт доступность.
    let mut visible: Vec<_> = rows.iter().filter(|v| v.received <= at).collect();
    visible.sort_unstable_by_key(|r| (r.data.start, r.rev, r.received));
    for row in visible {
        let old = by_start.entry(row.data.start).or_insert(row);
        if row.rev == old.rev && (row.data != old.data || row.confirmed != old.confirmed) {
            return Err("Две разные свечи с одним номером редакции".into());
        }
        if row.rev > old.rev {
            *old = row;
        }
    }
    Ok(by_start)
}

impl Market {
    /// Один ключ ряда совпадает с instrument. Без новых закрытых окон и
    /// уведомлений об исправлениях обращений к имитатору нет.
    pub fn refresh(
        &mut self,
        sim: &mut Finam<'_>,
        decision: i64,
        plan: &Plan,
        ticket: &Ticket,
    ) -> Result<engine::Run> {
        ticket.check()?;
        let key = sim.series.instrument.as_str();
        let cal = sim.calendar;
        validate_calendar(sim.series, &cal.data)?;
        if cal.rev < 1
            || cal.confirmed.is_none_or(|t| t < 0 || t > cal.received)
            || cal.received > decision
        {
            return Err("Календарь пока недоступен".into());
        }
        let bars = cal.data.partition_point(|w| w.end <= decision);
        let windows = &cal.data[..bars];
        let closed = windows.last().ok_or("Нет закрытых окон")?.end;
        let (previous, cutoff) = last_cut(&self.0)?;
        let state: Option<(i64, i64, usize)> = if self.0.table_exists(None, "refresh_state")? {
            self.0
                .query_row(
                    "SELECT batch,synced,bars FROM refresh_state WHERE name=?",
                    [key],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?
        } else {
            None
        };
        if decision < cutoff || state.is_some_and(|(_, synced, _)| decision < synced) {
            return Err("Время синхронизации меньше предыдущего".into());
        }
        let old_spec: Option<String> = self
            .0
            .query_row("SELECT spec FROM series WHERE name=?", [key], |r| r.get(0))
            .optional()?;
        let mut update_calendar = true;
        let mut extension = None;
        if let Some(raw) = &old_spec {
            if serde_json::from_str::<Series>(raw)? != *sim.series {
                return Err("Изменился ключ ряда".into());
            }
            let old = schedule(&self.0, key, previous, sim.series)?;
            if old.rev > cal.rev
                || (old.rev == cal.rev && (cal.data != old.data || cal.confirmed != old.confirmed))
            {
                return Err("Конфликт версий календаря".into());
            }
            update_calendar = old.rev != cal.rev;
            if update_calendar && cal.received >= old.received && cal.data.starts_with(&old.data) {
                extension = Some((key, old.rev));
            }
        }
        // После чужой записи или смены расписания ищем также внутренние пропуски.
        let prefix = state
            .filter(|(batch, _, _)| (!update_calendar || extension.is_some()) && previous == *batch)
            .map(|(_, _, n)| n)
            .filter(|n| *n <= bars);
        let mut existing = BTreeMap::new();
        if prefix.is_none() && old_spec.is_some() {
            for slot in self.replay(key, previous)?.slots {
                if let Some(row) = slot.observation {
                    existing.insert(slot.window.start, row);
                }
            }
        }
        let available = index(sim.observations, decision)?;
        let mut need = BTreeMap::new();
        for w in &windows[prefix.unwrap_or_default()..] {
            if existing
                .get(&w.start)
                .is_none_or(|v| v.data.quote.is_none())
            {
                need.insert(w.start, *w);
            }
        }
        // У имитатора rev>1 — явное уведомление об исправлении. Старая
        // редакция не откатывает состояние даже при позднем повторе.
        for row in available.values().filter(|r| r.rev > 1) {
            let start = row.data.start;
            if need.contains_key(&start) {
                continue;
            }
            let i = windows
                .binary_search_by_key(&start, |w| w.start)
                .map_err(|_| "Исправление за пределами календаря")?;
            let mut query=self.0.prepare_cached("SELECT rev,confirmed,received,data FROM versions WHERE name=? AND start=? ORDER BY rev DESC LIMIT 1")?;
            let mut rows = query.query(params![key, start])?;
            let old: Revision<Candle> =
                super::decode(rows.next()?.ok_or("Нет исходной редакции")?)?;
            if row.rev == old.rev && (row.data != old.data || row.confirmed != old.confirmed) {
                return Err("Конфликт сохранённой редакции свечи".into());
            }
            if row.rev > old.rev {
                need.insert(start, windows[i]);
            }
        }
        if let Some(n) = prefix.filter(|&n| n > 0 && n < bars) {
            let overlap = windows[n - 1];
            if available.contains_key(&overlap.start) {
                need.insert(overlap.start, overlap);
            }
        }
        let observations =
            sim.pages(&need.into_values().collect::<Vec<_>>(), &available, ticket)?;
        ticket.check()?;
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if last_cut(&tx)?.0 != previous {
            return Err("Архив изменился. Повторите обновление".into());
        }
        let batch = if update_calendar || !observations.is_empty() {
            append(
                &tx,
                decision,
                &[Packet {
                    key,
                    series: sim.series,
                    calendar: update_calendar.then_some(cal),
                    observations: &observations,
                }],
                false,
            )?
        } else {
            previous
        };
        #[cfg(test)]
        tests::interrupt(&tx, "writing");
        ticket.check()?;
        let run = Self::apply_in(&tx, engine::Change::Activate(plan), batch, extension)?;
        if !run.snapshot.calendars.contains_key(key)
            || run
                .snapshot
                .outputs
                .values()
                .any(|r| matches!(r.value, engine::Value::Gap { .. }))
        {
            return Err("План расчёта не покрывает ряд или в истории есть пропуск".into());
        }
        tx.execute_batch(STATE)?;
        tx.execute(
            "INSERT OR REPLACE INTO refresh_state VALUES(?,?,?,?,?)",
            params![key, batch, decision, closed, bars],
        )?;
        #[cfg(test)]
        tests::interrupt(&tx, "before");
        ticket.check()?;
        tx.commit()?;
        #[cfg(test)]
        tests::interrupt(&self.0, "after");
        Ok(run)
    }
}

const DEMO: &str = "SIM.M5";
const STEP: i64 = 300;

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Card {
    pub batch: i64,
    pub decision: i64,
    pub synced: i64,
    pub closed: i64,
    pub bars: usize,
    /// Рубли за одну единицу, только для отображения.
    pub ema200: Option<f64>,
}

fn card(snapshot: &engine::Snapshot, synced: i64, bars: usize) -> Result<Card> {
    let reading = snapshot
        .outputs
        .get("ema200")
        .ok_or("Нет показания EMA200")?;
    let ema200 = match reading.value {
        engine::Value::Ready(v) => Some(v as f64 / 1e12),
        engine::Value::Warmup { .. } => None,
        _ => return Err("В ряду есть пропуск".into()),
    };
    Ok(Card {
        batch: snapshot.batch,
        decision: snapshot.decision,
        synced,
        closed: reading.closed.ok_or("Нет закрытой свечи")?,
        bars,
        ema200,
    })
}

/// Читаем один результат без загрузки календаря и истории. После аварийной
/// остановки SQLite может понадобиться запись для отката горячего журнала.
pub fn saved(path: impl AsRef<Path>) -> Result<Option<Card>> {
    // Остановка после создания файла, до первой записи схемы.
    if !path.as_ref().try_exists()? || path.as_ref().metadata()?.len() == 0 {
        return Ok(None);
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    if database_id(&db)? != (APP_ID, 2) {
        return Err("Другой формат базы".into());
    }
    if !db.table_exists(None, "refresh_state")? {
        return Ok(None);
    }
    let saved: Option<(String, i64, usize)> = db.query_row(
        "SELECT snapshot, synced, bars FROM active_plan JOIN refresh_state USING(batch) WHERE name=?",
        [DEMO], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    saved
        .map(|(raw, t, n)| card(&serde_json::from_str(&raw)?, t, n))
        .transpose()
}

/// Учебный инструмент непрерывно торгуется с шагом M5. Первый расчёт охватывает
/// сутки. Начало следующего окна подтверждает закрытие предыдущего.
pub fn demo(path: impl AsRef<Path>, now: i64, ticket: &Ticket) -> Result<Card> {
    ticket.check()?;
    update_demo(&mut Market::open(path)?, now, ticket)
}

fn update_demo(m: &mut Market, now: i64, ticket: &Ticket) -> Result<Card> {
    let series = Series {
        source: "SIM".into(),
        venue: "OFFLINE".into(),
        instrument: DEMO.into(),
        mode: "REG".into(),
        period_seconds: STEP,
        currency: "RUB".into(),
        calendar: "UTC".into(),
        adjustment: Adjustment::Raw,
    };
    let end = now / STEP * STEP;
    if end < STEP || now > i64::MAX - 2048 * STEP {
        return Err("Проверьте время устройства".into());
    }
    let (batch, _) = last_cut(&m.0)?;
    let mut calendar = if batch == 0 {
        Calendar {
            rev: 0,
            received: 0,
            confirmed: Some(0),
            data: Vec::new(),
        }
    } else {
        schedule(&m.0, DEMO, batch, &series)?
    };
    let first = calendar
        .data
        .first()
        .map_or((end - 86400).max(0), |w| w.start);
    let next = calendar.data.last().map_or(first, |w| w.end);
    if end > next {
        calendar.rev += 1;
        calendar.received = now;
        calendar.confirmed = Some(now);
        calendar.data.extend(
            (next..end + STEP * 2048)
                .step_by(STEP as usize)
                .map(|start| Window {
                    start,
                    end: start + STEP,
                    tick_micros: 10_000,
                    units_per_base: 1,
                }),
        );
    }
    let from = m
        .current()?
        .and_then(|s| s.outputs.get("ema200")?.closed)
        .map_or(first, |t| t - STEP);
    let mut quotes = vec![];
    for start in (from..end).step_by(STEP as usize) {
        ticket.check()?;
        let price = 100_000_000 + (start / STEP % 107) * 10_000;
        quotes.push(Revision {
            rev: 1,
            confirmed: Some(start + STEP),
            received: now,
            data: Candle {
                start,
                end: start + STEP,
                quote: Some(Quote {
                    ohlc: [price; 4],
                    volume: 1,
                }),
            },
        });
    }
    let plan = Plan {
        version: 1,
        nodes: vec![
            Node::Bars {
                id: "m5".into(),
                key: DEMO.into(),
                currency: "RUB".into(),
                frame: Frame::Native,
            },
            Node::Ema {
                id: "ema200".into(),
                input: "m5".into(),
                period: 200,
                currency: "RUB".into(),
            },
        ],
    };
    let mut sim = Finam::new(&series, &calendar, &quotes);
    let run = m.refresh(&mut sim, now, &plan, ticket)?;
    card(&run.snapshot, now, ((end - first) / STEP) as usize)
}

#[cfg(test)]
mod tests;
