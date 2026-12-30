//! Укрупнение скорректированных OHLC по полному расписанию торгов в UTC.
use crate::{analysis::Bar, archive::market::View};
use serde::{Deserialize, Serialize};

const DAY: i64 = 86_400;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Frame {
    Native,
    Fixed {
        seconds: i64,
        /// Любая граница сетки, секунды Unix UTC.
        anchor: i64,
        partial: Partial,
    },
    Day,
    Week,
    Month,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Partial {
    Keep,
    /// Исключить интервалы, где плановая длительность торгов меньше шага сетки.
    Drop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Closed {
    pub bar: Bar,
    pub end: i64,
    pub known: i64,
}

impl Closed {
    /// Проверка порядка и времени доступности перед изменением состояния блока.
    pub(crate) fn after(mut self, previous: Option<Self>) -> Result<Self, String> {
        let b = self.bar;
        if b.ts < 0
            || b.ts >= self.end
            || self.known < self.end
            || previous.is_some_and(|p| p.end > b.ts)
            || b.high < b.open.max(b.close)
            || b.low > b.open.min(b.close)
        {
            return Err("invalid or overlapping candle".into());
        }
        if let Some(p) = previous {
            self.known = self.known.max(p.known);
        }
        Ok(self)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Bars {
    pub values: Vec<Closed>,
    /// Число исходных окон в завершённых группах, включая отброшенные.
    pub consumed: usize,
    /// Начало первого закрытого окна без доступной цены.
    pub gap: Option<i64>,
}

// Григорианский календарь. В мартовском году февраль последний, поэтому
// добавочный день не сдвигает остальные месяцы. 146097 дней в 400 годах.
fn month(days_since_epoch: i64) -> i64 {
    let days = days_since_epoch + 719_468;
    let d = days % 146_097;
    let year = (d - d / 1460 + d / 36524 - d / 146096) / 365;
    let day = d - (365 * year + year / 4 - year / 100);
    (days / 146_097 * 400 + year) * 12 + (5 * day + 2) / 153
}

impl Frame {
    // Сдвиг начала на целое число периодов не меняет сетку.
    pub(crate) fn canonical(mut self) -> Result<Self, String> {
        if let Self::Fixed {
            seconds, anchor, ..
        } = &mut self
        {
            if *seconds <= 0 {
                return Err("invalid interval".into());
            }
            *anchor = anchor.rem_euclid(*seconds);
        }
        Ok(self)
    }

    // Для проверки дублей. Ограничения на кратность интервала источнику
    // при агрегации остаются свойством исходного способа построения.
    pub(crate) fn identity(self) -> Result<Self, String> {
        Ok(match self.canonical()? {
            Self::Fixed {
                seconds: DAY,
                anchor: 0,
                partial: Partial::Keep,
            } => Self::Day,
            Self::Fixed {
                seconds,
                anchor,
                partial: Partial::Keep,
            } if seconds == 7 * DAY && anchor == 4 * DAY => Self::Week,
            grid => grid,
        })
    }

    fn bucket(self, ts: i64) -> i128 {
        match self {
            Self::Native => ts.into(),
            Self::Fixed {
                seconds, anchor, ..
            } => (i128::from(ts) - i128::from(anchor)).div_euclid(seconds.into()),
            Self::Day => (ts / DAY).into(),
            // 1 января 1970 года — четверг. Неделя начинается с понедельника.
            Self::Week => ((ts / DAY + 3) / 7).into(),
            Self::Month => month(ts / DAY).into(),
        }
    }
}

/// `from` — прежнее значение `consumed` при неизменных календаре, сетке и
/// обработанном префиксе. Поставщик задаёт все плановые окна до конца периода.
/// Последнее из них определяет закрытие даже в сокращённую сессию.
pub fn aggregate(view: &View, frame: Frame, from: usize) -> Result<Bars, String> {
    view.validate_slots().map_err(|e| e.to_string())?;
    aggregate_checked(view, frame, from)
}

// Внутри Market календарь и цены уже проверены при чтении из SQLite.
// Повторно пересчитывать корректировку на каждом интервале не требуется.
pub(crate) fn aggregate_checked(view: &View, frame: Frame, from: usize) -> Result<Bars, String> {
    let windows = &view.calendar.data;
    let period = view.series.period_seconds;
    if period <= 0 || from > view.slots.len() || view.slots.len() > windows.len() {
        return Err("invalid source period or cursor".into());
    }
    if view.calendar.received > view.decision
        || view
            .calendar
            .confirmed
            .is_none_or(|t| t < 0 || t > view.calendar.received)
        || windows
            .get(view.slots.len())
            .is_some_and(|w| w.end <= view.decision)
    {
        return Err("calendar or slot coverage inconsistent with decision".into());
    }
    let too_coarse = match frame {
        Frame::Native => false,
        Frame::Fixed { seconds, .. } => seconds < period || seconds % period != 0,
        Frame::Day => period > DAY,
        Frame::Week => period > 7 * DAY,
        Frame::Month => period > 31 * DAY,
    };
    if too_coarse {
        return Err("incompatible source period".into());
    }
    let same = |a, b| frame.bucket(a) == frame.bucket(b);
    if from > 0 && from < windows.len() && same(windows[from - 1].start, windows[from].start) {
        return Err("cursor splits a group".into());
    }
    // До активации проверяем и будущие границы в известном расписании.
    if from == 0
        && frame != Frame::Native
        && windows
            .iter()
            .any(|w| w.start < 0 || w.end <= w.start || !same(w.start, w.end - 1))
    {
        return Err("source candle crosses frame boundary".into());
    }
    let mut out = Bars {
        values: Vec::new(),
        consumed: from,
        gap: None,
    };
    let mut current: Option<Closed> = None;
    let mut duration = 0;
    for (i, slot) in view.slots.iter().enumerate().skip(from) {
        let w = slot.window;
        if w != windows[i]
            || w.end > view.decision
            || w.start < 0
            || w.end <= w.start
            || slot.observation.as_ref().is_some_and(|r| {
                let confirmed = r.confirmed.unwrap_or(r.received);
                r.data.start != w.start
                    || r.data.end != w.end
                    || confirmed < w.end
                    || confirmed > r.received
                    || r.received > view.decision
            })
            || slot.adjusted.is_some_and(|bar| bar.ts != w.start)
        {
            return Err("slot outside calendar or decision".into());
        }
        let (Some(bar), Some(revision)) = (slot.adjusted, &slot.observation) else {
            out.gap = Some(w.start);
            break;
        };
        let group = current.get_or_insert(Closed {
            bar,
            end: w.end,
            known: view.calendar.received,
        });
        group.bar.high = group.bar.high.max(bar.high);
        group.bar.low = group.bar.low.min(bar.low);
        group.bar.close = bar.close;
        group.end = w.end;
        group.known = group.known.max(revision.received);
        duration += w.end - w.start;
        if windows
            .get(i + 1)
            .is_some_and(|next| same(w.start, next.start))
        {
            continue;
        }
        if !matches!(frame, Frame::Fixed { seconds, partial: Partial::Drop, .. } if duration < seconds)
        {
            out.values.push(*group);
        }
        current = None;
        duration = 0;
        out.consumed = i + 1;
    }
    Ok(out)
}
