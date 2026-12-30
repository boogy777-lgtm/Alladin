//! Наблюдаемые факторы на паре срезов. Весов и торговых решений здесь нет.
mod events;
mod prices;

use crate::archive::{market::Market, Result};
use serde::Serialize;

pub use events::{CalendarKind, CalendarWindow, Future, Journal, News};
pub use prices::{Anomaly, Link, Motion, Phase};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Profile {
    pub primary: String,
    pub external: String,
    /// Идентификатор ленты локальных событий данного инструмента.
    pub source: String,
    /// Предел возраста последней цены и задержки получения данных, секунды.
    pub max_age: i64,
    /// Для доходности основного ряда в t брать внешний ряд в t − lag.
    pub lag: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Quality {
    Ready,
    Missing,
    Offline,
    Warmup,
    Gap,
    Delayed,
    Stale,
    Expired,
    Unaligned,
    Undefined,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Factor<T> {
    pub known: Option<i64>,
    pub quality: Quality,
    pub value: Option<T>,
}

impl<T> Factor<T> {
    fn ready(known: i64, value: T) -> Self {
        Self {
            known: Some(known),
            quality: Quality::Ready,
            value: Some(value),
        }
    }

    fn absent(quality: Quality, known: Option<i64>) -> Self {
        Self {
            known,
            quality,
            value: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Snapshot {
    pub version: &'static str,
    pub profile: Profile,
    pub batch: i64,
    pub cut: u64,
    pub decision: i64,
    pub r05: Factor<Motion>,
    pub r06: Factor<Future>,
    pub r07: Factor<Vec<CalendarWindow>>,
    pub r08: Factor<Link>,
    pub r09: Factor<Vec<News>>,
    pub meta: Factor<Motion>,
}

impl Journal {
    /// Для точного повтора сохранить оба номера и профиль рядом с результатом.
    pub fn evaluate(&self, market: &Market, batch: i64, cut: u64, p: &Profile) -> Result<Snapshot> {
        if p.primary == p.external
            || p.max_age < 0
            || p.lag < 0
            || [&p.primary, &p.external, &p.source]
                .iter()
                .any(|s| s.trim().is_empty())
        {
            return Err("invalid context profile".into());
        }
        let a = market.tail(&p.primary, batch, None, prices::N)?;
        let b = market.tail(&p.external, batch, None, prices::N)?;
        // Для META нужен последний внешний срез. Только R08 может
        // потребовать отдельное окно с более ранней правой границей.
        let earlier;
        let paired = match (
            a.as_ref().and_then(|v| v.slots.last()),
            b.as_ref().and_then(|v| v.slots.last()),
        ) {
            (Some(x), Some(y)) if y.window.end > x.window.end - p.lag => {
                earlier = market.tail(&p.external, batch, Some(x.window.end - p.lag), prices::N)?;
                earlier.as_ref()
            }
            _ => b.as_ref(),
        };
        let decision = match a.as_ref().or(b.as_ref()) {
            Some(v) => v.decision,
            None => market.decision_at(batch)?,
        };
        let events = self.visible(cut, decision, &p.source)?;
        Ok(Snapshot {
            version: "context/1",
            profile: p.clone(),
            batch,
            cut,
            decision,
            r05: prices::motion(a.as_ref(), p.max_age),
            r06: events.future(decision, p.max_age),
            r07: events.calendar(decision, p.max_age),
            r08: prices::link(a.as_ref(), paired, p),
            r09: events.news(decision, p.max_age),
            meta: prices::motion(b.as_ref(), p.max_age),
        })
    }
}
