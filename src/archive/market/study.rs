//! Один проход по закрытым свечам с теми же правилами восстановления, что у EMA.
use super::{
    engine::{load_point, save_point, TABLES},
    load_quotes, timeline, Market, Result,
};
use crate::{
    episodes::{Settings, Study},
    frames::{aggregate_checked, Frame},
};
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};

pub const METHOD: &str = "episodes/2";

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Snapshot {
    pub method: &'static str,
    pub key: String,
    pub frame: Frame,
    pub settings: Settings,
    pub calendar: i64,
    pub batch: i64,
    pub decision: i64,
    pub gap: Option<i64>,
    pub study: Study,
}

#[derive(Serialize, Deserialize)]
struct Point {
    consumed: usize,
    through: i64,
    study: Study,
}

impl Market {
    /// Полный повтор на выбранном срезе, без изменения базы.
    pub fn study(&self, key: &str, frame: Frame, batch: i64, cfg: &Settings) -> Result<Snapshot> {
        Ok(calculate(&self.0, key, frame, batch, cfg, false)?.0)
    }

    /// Сохраняет только состояние. Второй результат — число обработанных свечей.
    pub fn resume_study(
        &mut self,
        key: &str,
        frame: Frame,
        batch: i64,
        cfg: &Settings,
    ) -> Result<(Snapshot, usize)> {
        let tx = self
            .0
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(TABLES)?;
        let result = calculate(&tx, key, frame, batch, cfg, true)?;
        tx.commit()?;
        Ok(result)
    }
}

fn calculate(
    db: &Connection,
    key: &str,
    frame: Frame,
    batch: i64,
    cfg: &Settings,
    cache: bool,
) -> Result<(Snapshot, usize)> {
    on_view(db, key, frame, timeline(db, key, batch)?, cfg, cache)
}

pub(super) fn on_view(
    db: &Connection,
    key: &str,
    frame: Frame,
    mut view: super::View,
    cfg: &Settings,
    cache: bool,
) -> Result<(Snapshot, usize)> {
    let batch = view.batch;
    let mut settings = cfg.clone();
    settings.manual.retain(|m| m.entered <= view.decision);
    let cfg = &settings;
    let calendar = view.calendar.rev;
    let frame = frame.canonical()?;
    let instance = serde_json::to_string(&(METHOD, key, frame, calendar, cfg))?;
    let saved = if cache {
        load_point(db, key, &view, &instance, |p: &Point| {
            Some((p.consumed, p.through))
        })?
    } else {
        None
    };
    let (offset, mut study) = match saved {
        Some(p) => (p.consumed, p.study),
        None => (0, Study::new(cfg)?),
    };
    load_quotes(db, key, &mut view, offset)?;
    let bars = aggregate_checked(&view, frame, 0)?;
    let steps = bars.values.len();
    for bar in bars.values {
        study.push(bar, cfg)?;
    }
    if cache && bars.consumed > 0 {
        let point = Point {
            consumed: offset + bars.consumed,
            through: view.calendar.data[bars.consumed - 1].end,
            study,
        };
        save_point(db, &instance, batch, &point)?;
        study = point.study;
    }
    Ok((
        Snapshot {
            method: METHOD,
            key: key.to_owned(),
            frame,
            settings,
            calendar,
            batch,
            decision: view.decision,
            gap: bars.gap,
            study,
        },
        steps,
    ))
}
