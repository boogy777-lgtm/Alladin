//! Один проход по номерам срезов архива. Прогноз и первый полный факт
//! добавляются отдельно. Передвинуть можно только указатель последнего среза.
mod meta;
use super::{cut_time, engine, read_range, study, timeline, Adjustment, Market, Result, View};
use crate::{
    analysis::Reaction,
    episodes::{Role, Settings, Study},
    frames::{aggregate_checked, Frame, Partial},
    research::{Fact, Features, Protocol, Record, Report, HORIZON, METHOD},
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS research_runs(
    id INTEGER PRIMARY KEY, name TEXT NOT NULL, method TEXT NOT NULL,
    config TEXT NOT NULL, cursor INTEGER NOT NULL, UNIQUE(name,method));
CREATE TABLE IF NOT EXISTS forecasts(
    run INTEGER NOT NULL, contact INTEGER NOT NULL, batch INTEGER NOT NULL,
    data TEXT NOT NULL, PRIMARY KEY(run,contact)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS research_facts(
    run INTEGER NOT NULL, contact INTEGER NOT NULL, batch INTEGER NOT NULL,
    data TEXT NOT NULL, PRIMARY KEY(run,contact)) WITHOUT ROWID;";

fn run(db: &Connection, p: &Protocol) -> Result<Option<(i64, i64)>> {
    let saved = db
        .query_row(
            "SELECT id,cursor,config FROM research_runs WHERE name=? AND method=?",
            params![p.key, METHOD],
            |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, String>(2)?)),
        )
        .optional()?;
    let Some((id, cursor, config)) = saved else {
        return Ok(None);
    };
    if config != configuration(p)? {
        return Err("protocol already frozen for this series and method".into());
    }
    Ok(Some((id, cursor)))
}

fn configuration(p: &Protocol) -> Result<String> {
    Ok(serde_json::to_string(&(
        crate::research::REGISTRY,
        study::METHOD,
        crate::bands::METHOD,
        p,
    ))?)
}

fn register(tx: &Connection, p: &Protocol, batch: i64) -> Result<(i64, i64)> {
    if let Some(saved) = run(tx, p)? {
        return Ok(saved);
    }
    let cfg = &p.settings;
    Study::new(cfg)?;
    if !(0 < p.calibration && p.calibration < p.holdout && p.holdout < p.end)
        || cfg.automatic
        || !cfg.periods.is_empty()
        || cfg.manual.is_empty()
        || cfg.horizon as usize != HORIZON
        || (cfg.lower, cfg.upper, cfg.flat_bps) != (10, 10, 0)
    {
        return Err("incompatible support/1 protocol".into());
    }
    let view = timeline(tx, &p.key, batch)?;
    if view.series.period_seconds != 300
        || view.series.adjustment != Adjustment::Raw
        || view.series.source != "SIM"
    {
        return Err("support/1 requires synthetic raw M5".into());
    }
    // Восстановленный из CLI v1 календарь не подтверждает доступность
    // свечей. Такие ряды создаёт только migrate_copy в новой базе.
    if tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM versions WHERE name=? AND batch<=? AND confirmed IS NULL)",
        params![p.key, batch],
        |r| r.get::<_, bool>(0),
    )? {
        return Err("unconfirmed observations in migrated series".into());
    }
    tx.execute(
        "INSERT INTO research_runs(name,method,config,cursor) VALUES(?,?,?,0)",
        params![p.key, METHOD, configuration(p)?],
    )?;
    Ok((tx.last_insert_rowid(), 0))
}

fn entries(db: &Connection, id: i64, after: i64, batch: i64) -> Result<Vec<Record>> {
    let mut q = db.prepare(
        "SELECT p.data,f.data FROM forecasts p LEFT JOIN research_facts f
            ON p.run=f.run AND p.contact=f.contact AND f.batch<=?2
         WHERE p.run=?1 AND p.batch<=?2 AND p.batch>?3 ORDER BY p.contact",
    )?;
    let mut rows = q.query([id, batch, after])?;
    let mut records = Vec::new();
    while let Some(row) = rows.next()? {
        let mut record: Record = serde_json::from_str(row.get_ref(0)?.as_str()?)?;
        if let Some(raw) = row.get_ref(1)?.as_str_or_null()? {
            record.fact = Some(serde_json::from_str(raw)?);
        }
        records.push(record);
    }
    Ok(records)
}

impl Market {
    /// Восстановить опубликованные записи и только уже доступные тогда факты.
    pub fn journal(&self, p: &Protocol, batch: i64) -> Result<Vec<Record>> {
        cut_time(&self.0, batch)?;
        let (id, _) = run(&self.0, p)?
            .filter(|(_, cursor)| *cursor >= batch)
            .ok_or("research has not reached this cut")?;
        entries(&self.0, id, 0, batch)
    }

    /// Обработать пропущенные пакеты в том же порядке, что при отдельных вызовах.
    /// При чтении прежнего среза расчёт не откатывает курсор.
    pub fn research(&mut self, p: &Protocol, batch: i64) -> Result<Report> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let decision = cut_time(&tx, batch)?;
        tx.execute_batch(TABLES)?;
        tx.execute_batch(engine::TABLES)?;
        let (id, cursor) = register(&tx, p, batch)?;
        let mut records = entries(&tx, id, 0, batch.min(cursor))?;
        if batch > cursor {
            let mut pending: Vec<_> = (0..records.len())
                .filter(|&i| records[i].fact.is_none())
                .collect();
            let mut current: Option<View> = None;
            let mut query = tx.prepare(
                "SELECT batch,min(start) FROM versions WHERE name=? AND batch>? AND batch<=?
                 GROUP BY batch ORDER BY batch",
            )?;
            for cut in query.query_map(params![p.key, cursor, batch], |r| {
                Ok((r.get(0)?, r.get::<_, i64>(1)?))
            })? {
                let (cut, start) = cut?;
                // Не декодируем полное расписание повторно до пакета с календарём.
                let view = match &mut current {
                    Some(v) if start != super::CALENDAR => {
                        v.batch = cut;
                        v.decision = cut_time(&tx, cut)?;
                        v
                    }
                    _ => current.insert(timeline(&tx, &p.key, cut)?),
                };
                for &i in &pending {
                    let record = &mut records[i];
                    if let Some(fact) = mature(&tx, p, view, record)? {
                        tx.execute(
                            "INSERT INTO research_facts VALUES(?,?,?,?)",
                            params![
                                id,
                                record.features.attempt.contact.bar.ts,
                                view.batch,
                                serde_json::to_string(&fact)?
                            ],
                        )?;
                        record.fact = Some(fact);
                    }
                }
                pending.retain(|&i| records[i].fact.is_none());
                if let Some(record) = contact(&tx, p, view, &records)? {
                    tx.execute(
                        "INSERT INTO forecasts VALUES(?,?,?,?)",
                        params![
                            id,
                            record.features.attempt.contact.bar.ts,
                            record.batch,
                            serde_json::to_string(&record)?
                        ],
                    )?;
                    pending.push(records.len());
                    records.push(record);
                }
            }
            tx.execute("UPDATE research_runs SET cursor=? WHERE id=?", [batch, id])?;
        }
        tx.commit()?;
        Ok(p.report(batch, decision, &records))
    }
}

fn contact(db: &Connection, p: &Protocol, view: &View, past: &[Record]) -> Result<Option<Record>> {
    let decision = view.decision;
    let batch = view.batch;
    let calendar = view.calendar.rev;
    let schedule = &view.calendar.data;
    let next = schedule.partition_point(|w| w.end <= decision);
    if decision >= p.end
        || next == 0
        || schedule[next - 1].end != decision
        || schedule.len() - next < HORIZON
        || past
            .last()
            .is_some_and(|r| schedule[next - 1].start < r.due())
    {
        return Ok(None);
    }
    let windows = schedule[next..next + HORIZON].try_into()?;
    let native = study::on_view(db, &p.key, Frame::Native, view.clone(), &p.settings, true)?.0;
    let Some((attempt, previous_contacts)) = native.study.tracks.iter().find_map(|t| {
        let a = t.last.as_ref()?;
        (a.role == Role::Support && a.contact.end == decision && a.reaction == Reaction::Pending)
            .then(|| (a.clone(), t.contacts - 1))
    }) else {
        return Ok(None);
    };
    let hour = Frame::Fixed {
        seconds: 3600,
        anchor: 0,
        partial: Partial::Drop,
    };
    let hourly = Settings {
        periods: vec![1],
        automatic: false,
        ..Settings::default()
    };
    let h = study::on_view(db, &p.key, hour, view.clone(), &hourly, true)?.0;
    let band = &h.study.bands[0];
    let Some(trend) = band.interaction().filter(|i| i.slope < 0) else {
        return Ok(None);
    };
    let features = Features {
        attempt,
        previous_contacts,
        slope: trend.slope,
        hour_end: h.study.closed.ok_or("missing hour")?,
    };
    Ok(Some(Record {
        batch,
        decision,
        calendar,
        windows,
        forecasts: p.predict(past, &features),
        features,
        fact: None,
    }))
}

/// Свеча контакта и сетка горизонта взяты из прогноза. Цены последующих
/// окон читаются из текущего среза. Редакция не подменяет исходный сигнал.
fn mature(db: &Connection, p: &Protocol, view: &mut View, r: &Record) -> Result<Option<Fact>> {
    if view.decision < r.due() {
        return Ok(None);
    }
    let schedule = &view.calendar.data;
    let first = schedule.partition_point(|w| w.end <= r.decision);
    if schedule.get(first..first + HORIZON) != Some(r.windows.as_slice()) {
        return Ok(None);
    }
    let calendar = std::mem::replace(&mut view.calendar.data, r.windows.to_vec());
    read_range(db, &p.key, view, r.windows[0].start, r.due())?;
    let bars = aggregate_checked(view, Frame::Native, 0)?;
    view.calendar.data = calendar;
    view.slots.clear();
    if bars.gap.is_some() {
        return Ok(None);
    }
    let mut attempt = r.features.attempt.clone();
    for bar in bars.values {
        attempt.advance(bar, &p.settings);
    }
    Ok(Some(Fact {
        batch: view.batch,
        known: view.decision,
        reaction: attempt.reaction,
        direction: attempt.direction,
        path: attempt.path,
    }))
}
