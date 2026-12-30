use super::{Factor, Quality};
use crate::archive::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum CalendarKind {
    Session,
    Holiday,
    Earnings,
    Quarter,
    Rebalance,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
enum Data {
    Status {
        online: bool,
    },
    Future {
        contract: String,
        expires: i64,
        price: i64,
        spot: i64,
        open_interest: Option<u64>,
        option_volume: Option<u64>,
    },
    Calendar {
        kind: CalendarKind,
        start: i64,
        end: i64,
        /// Идентификатор отдельной записи R09 с фактом публикации.
        release: Option<String>,
    },
    News {
        actual: Option<i64>,
        expected: Option<i64>,
        until: i64,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    source: String,
    id: String,
    rev: u64,
    published: i64,
    received: i64,
    data: Data,
}

impl Event {
    fn stream(&self) -> &'static str {
        match self.data {
            Data::Status { .. } => "status",
            Data::Future { .. } => "r06",
            Data::Calendar { .. } => "r07",
            Data::News { .. } => "r09",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Future {
    pub id: String,
    pub rev: u64,
    pub published: i64,
    pub received: i64,
    pub contract: String,
    pub rolled_from: Option<String>,
    pub expires: i64,
    pub seconds_left: i64,
    pub basis: i128,
    pub open_interest: Option<u64>,
    pub option_volume: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CalendarWindow {
    pub id: String,
    pub rev: u64,
    pub published: i64,
    pub received: i64,
    pub kind: CalendarKind,
    pub start: i64,
    pub end: i64,
    pub active: bool,
    pub release: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct News {
    pub id: String,
    pub rev: u64,
    pub published: i64,
    pub received: i64,
    pub until: i64,
    pub actual: Option<i64>,
    pub expected: Option<i64>,
    pub surprise: Option<i128>,
}

/// Первичная запись — локальные пакеты JSON. Индекс восстанавливается их повторным импортом.
#[derive(Default)]
pub struct Journal {
    cut: u64,
    rows: BTreeMap<(String, &'static str, String, u64), (u64, Event)>,
}

impl Journal {
    /// Конфликт в любой строке отменяет пакет. Повтор сохраняет первое получение.
    pub fn import_json(&mut self, json: &str) -> Result<u64> {
        let input: Vec<Event> = serde_json::from_str(json)?;
        let mut pending = BTreeMap::new();
        let cut = self.cut.checked_add(1).ok_or("event cut overflow")?;
        for e in input {
            if e.id.trim().is_empty()
                || e.source.trim().is_empty()
                || e.rev == 0
                || e.published < 0
                || e.received < e.published
                || match &e.data {
                    Data::Future {
                        contract, expires, ..
                    } => contract.trim().is_empty() || *expires <= e.published,
                    Data::Calendar {
                        start,
                        end,
                        release,
                        ..
                    } => {
                        *start < 0
                            || start >= end
                            || release.as_ref().is_some_and(|s| s.trim().is_empty())
                    }
                    Data::News { until, .. } => *until <= e.published,
                    Data::Status { .. } => false,
                }
            {
                return Err("invalid event".into());
            }
            let key = (e.source.clone(), e.stream(), e.id.clone(), e.rev);
            if let Some((_, old)) = self.rows.get(&key).or_else(|| pending.get(&key)) {
                if old.published != e.published || old.data != e.data {
                    return Err("conflicting event revision".into());
                }
                // Внутри одного пакета порядок строк произволен.
                if e.received < old.received && pending.contains_key(&key) {
                    pending.insert(key, (cut, e));
                }
            } else {
                pending.insert(key, (cut, e));
            }
        }
        if !pending.is_empty() {
            self.rows.extend(pending);
            self.cut = cut;
        }
        Ok(self.cut)
    }

    pub(super) fn visible(&self, cut: u64, decision: i64, source: &str) -> Result<Visible<'_>> {
        if cut > self.cut {
            return Err("unknown event cut".into());
        }
        // Ключ индекса упорядочен по возрастанию редакции. Новая редакция
        // замещает старую только после получения и только на данном срезе.
        let mut latest = BTreeMap::new();
        for (batch, e) in self.rows.values() {
            if *batch <= cut && e.received <= decision && e.source == source {
                latest.insert((e.stream(), &e.id), e);
            }
        }
        let mut v = Visible::default();
        for e in latest.into_values() {
            match e.data {
                Data::Status { .. } => {
                    // При одновременных противоречивых состояниях
                    // консервативно приостанавливаем расчёт.
                    let priority = |s: &Event| {
                        (
                            s.published,
                            matches!(s.data, Data::Status { online: false }),
                            s.received,
                        )
                    };
                    if v.status.is_none_or(|old| priority(e) > priority(old)) {
                        v.status = Some(e);
                    }
                }
                Data::Calendar { .. } => v.calendar.push(e),
                Data::News { .. } => v.news.push(e),
                Data::Future { .. } => v.futures.push(e),
            }
        }
        Ok(v)
    }
}

#[derive(Default)]
pub(super) struct Visible<'a> {
    status: Option<&'a Event>,
    calendar: Vec<&'a Event>,
    news: Vec<&'a Event>,
    futures: Vec<&'a Event>,
}

impl Visible<'_> {
    fn feed_known(&self, limit: i64) -> std::result::Result<i64, Quality> {
        if let Some(status) = self.status {
            if matches!(status.data, Data::Status { online: false }) {
                return Err(Quality::Offline);
            }
            if status.received - status.published > limit {
                return Err(Quality::Delayed);
            }
            return Ok(status.received);
        }
        Ok(0)
    }

    fn check(&self, events: &[&Event], now: i64, limit: i64) -> std::result::Result<i64, Quality> {
        let mut known = self.feed_known(limit)?;
        if events.is_empty() {
            return Err(Quality::Missing);
        }
        for e in events {
            let end = match e.data {
                Data::Calendar { end, .. } => end,
                Data::News { until, .. } => until,
                _ => unreachable!(),
            };
            // Истёкшие записи не блокируют новые действующие сведения.
            if end > now && e.received - e.published > limit {
                return Err(Quality::Delayed);
            }
            known = known.max(e.received);
        }
        Ok(known)
    }

    pub(super) fn future(&self, now: i64, limit: i64) -> Factor<Future> {
        let mut known = match self.feed_known(limit) {
            Ok(t) => t,
            Err(q) => return Factor::absent(q, Some(now)),
        };
        // Один снимок активного контракта за момент публикации.
        let mut rows = self.futures.clone();
        rows.sort_unstable_by_key(|e| e.published);
        let Some((e, earlier)) = rows.split_last() else {
            return Factor::absent(Quality::Missing, Some(now));
        };
        if rows[rows.len().saturating_sub(3)..]
            .windows(2)
            .any(|p| p[0].published == p[1].published)
        {
            return Factor::absent(Quality::Undefined, Some(now));
        }
        let Data::Future {
            ref contract,
            expires,
            price,
            spot,
            open_interest,
            option_volume,
        } = e.data
        else {
            unreachable!()
        };
        if now >= expires {
            return Factor::absent(Quality::Expired, Some(now));
        }
        // Даже после экспирации прежняя запись определяет факт смены контракта.
        for observation in rows.iter().rev().take(2) {
            if observation.received - observation.published > limit {
                return Factor::absent(Quality::Delayed, Some(now));
            }
            known = known.max(observation.received);
        }
        if now - e.published > limit {
            return Factor::absent(Quality::Stale, Some(now));
        }
        let rolled_from = earlier.last().and_then(|old| match &old.data {
            Data::Future {
                contract: prior, ..
            } if prior != contract => Some(prior.clone()),
            _ => None,
        });
        Factor::ready(
            known,
            Future {
                id: e.id.clone(),
                rev: e.rev,
                published: e.published,
                received: e.received,
                contract: contract.clone(),
                rolled_from,
                expires,
                seconds_left: expires - now,
                basis: i128::from(price) - i128::from(spot),
                open_interest,
                option_volume,
            },
        )
    }

    pub(super) fn calendar(&self, now: i64, limit: i64) -> Factor<Vec<CalendarWindow>> {
        let known = match self.check(&self.calendar, now, limit) {
            Ok(t) => t,
            Err(q) => return Factor::absent(q, Some(now)),
        };
        let mut rows = Vec::new();
        for e in &self.calendar {
            if let Data::Calendar {
                kind,
                start,
                end,
                ref release,
            } = e.data
            {
                if end > now {
                    rows.push(CalendarWindow {
                        id: e.id.clone(),
                        rev: e.rev,
                        published: e.published,
                        received: e.received,
                        kind,
                        start,
                        end,
                        active: start <= now,
                        release: release.clone(),
                    });
                }
            }
        }
        if rows.is_empty() {
            return Factor::absent(Quality::Expired, Some(now));
        }
        Factor::ready(known, rows)
    }

    pub(super) fn news(&self, now: i64, limit: i64) -> Factor<Vec<News>> {
        let known = match self.check(&self.news, now, limit) {
            Ok(t) => t,
            Err(q) => return Factor::absent(q, Some(now)),
        };
        let mut rows = Vec::new();
        for e in &self.news {
            if let Data::News {
                actual,
                expected,
                until,
            } = e.data
            {
                if until > now {
                    rows.push(News {
                        id: e.id.clone(),
                        rev: e.rev,
                        published: e.published,
                        received: e.received,
                        until,
                        actual,
                        expected,
                        surprise: actual
                            .zip(expected)
                            .map(|(a, b)| i128::from(a) - i128::from(b)),
                    });
                }
            }
        }
        if rows.is_empty() {
            return Factor::absent(Quality::Expired, Some(now));
        }
        Factor::ready(known, rows)
    }
}
