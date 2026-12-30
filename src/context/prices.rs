use super::{Factor, Profile, Quality};
use crate::archive::market::{Slot, View};
use serde::Serialize;

// Два окна по четыре приращения со сдвигом на одну свечу.
pub(super) const N: usize = 6;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Phase {
    Normal,
    Warning,
    Shock,
    Recovery,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Anomaly {
    pub current: f64,
    pub baseline: f64,
    pub phase: Phase,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Motion {
    pub end: i64,
    pub close: i64,
    pub falling: bool,
    pub volume: Anomaly,
    pub speed: Anomaly,
    pub volatility: Anomaly,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Link {
    pub end: i64,
    pub lag: i64,
    pub period: i64,
    pub pairs: usize,
    pub previous: f64,
    pub correlation: f64,
    pub stable: bool,
}

struct Window<'a> {
    slots: &'a [Slot],
    known: i64,
    end: i64,
}

// До проверки покрытия не удаляем пропуски. Иначе доходность через
// пропущенную свечу выглядела бы как изменение цены за один интервал.
fn window(view: &View, until: i64, limit: i64) -> Result<Window<'_>, Quality> {
    let count = view.slots.partition_point(|s| s.window.end <= until);
    let slots = &view.slots[count.saturating_sub(N)..count];
    let mut known = view.calendar.received;
    for s in slots {
        let r = s.observation.as_ref().ok_or(Quality::Gap)?;
        if s.adjusted.is_none() || r.data.quote.is_none() {
            return Err(Quality::Gap);
        }
        if r.received - s.window.end > limit {
            return Err(Quality::Delayed);
        }
        known = known.max(r.received);
    }
    let end = slots.last().ok_or(Quality::Missing)?.window.end;
    if until - end > limit {
        return Err(Quality::Stale);
    }
    if slots.len() < N {
        return Err(Quality::Warmup);
    }
    Ok(Window { slots, known, end })
}

fn anomaly(samples: &[f64]) -> Anomaly {
    let classify = |s: &[f64]| {
        let mean = s[..4].iter().sum::<f64>() / 4.0;
        let phase = if s[4] == 0.0 {
            Phase::Normal
        } else if s[4] >= mean * 4.0 {
            Phase::Shock
        } else if s[4] >= mean * 2.0 {
            Phase::Warning
        } else {
            Phase::Normal
        };
        (mean, phase)
    };
    let (baseline, mut phase) = classify(&samples[1..]);
    if phase == Phase::Normal && classify(samples).1 == Phase::Shock {
        phase = Phase::Recovery;
    }
    Anomaly {
        current: samples[5],
        baseline,
        phase,
    }
}

pub(super) fn motion(view: Option<&View>, limit: i64) -> Factor<Motion> {
    let Some(v) = view else {
        return Factor::absent(Quality::Missing, None);
    };
    let w = match window(v, v.decision, limit) {
        Ok(w) => w,
        Err(q) => return Factor::absent(q, Some(v.decision)),
    };
    let mut volume = [0.0; N];
    let mut speed = [0.0; N];
    let mut volatility = [0.0; N];
    for (i, s) in w.slots.iter().enumerate() {
        let bar = s.adjusted.unwrap();
        let dt = (s.window.end - s.window.start) as f64;
        volume[i] = s.observation.as_ref().unwrap().data.quote.unwrap().volume as f64
            / s.window.units_per_base as f64
            / dt;
        speed[i] = bar.close.abs_diff(bar.open) as f64 / dt;
        volatility[i] = bar.high.abs_diff(bar.low) as f64 / dt;
    }
    let last = w.slots[N - 1].adjusted.unwrap();
    Factor::ready(
        w.known,
        Motion {
            end: w.end,
            close: last.close,
            falling: last.close < last.open,
            volume: anomaly(&volume),
            speed: anomaly(&speed),
            volatility: anomaly(&volatility),
        },
    )
}

fn returns(w: &Window<'_>) -> Result<[f64; N - 1], Quality> {
    let mut r = [0.0; N - 1];
    for (i, pair) in w.slots.windows(2).enumerate() {
        let a = pair[0].adjusted.unwrap().close;
        let b = pair[1].adjusted.unwrap().close;
        if a <= 0 || b <= 0 {
            return Err(Quality::Undefined);
        }
        r[i] = (b - a) as f64 / a as f64;
    }
    Ok(r)
}

fn pearson(x: &[f64], y: &[f64]) -> Result<f64, Quality> {
    let mean = |s: &[f64]| s.iter().sum::<f64>() / s.len() as f64;
    let (mx, my) = (mean(x), mean(y));
    let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
    for (a, b) in x.iter().zip(y) {
        let (u, v) = (a - mx, b - my);
        xx += u * u;
        xy += u * v;
        yy += v * v;
    }
    if xx == 0.0 || yy == 0.0 {
        return Err(Quality::Undefined);
    }
    Ok((xy / (xx * yy).sqrt()).clamp(-1.0, 1.0))
}

pub(super) fn link(a: Option<&View>, b: Option<&View>, p: &Profile) -> Factor<Link> {
    let (Some(a), Some(b)) = (a, b) else {
        return Factor::absent(Quality::Missing, None);
    };
    let compute = || {
        let x = window(a, a.decision, p.max_age)?;
        let y = window(b, x.end - p.lag, p.max_age)?;
        let period = a.series.period_seconds;
        if period != b.series.period_seconds
            || x.slots.iter().zip(y.slots).any(|(l, r)| {
                l.window.start - p.lag != r.window.start || l.window.end - p.lag != r.window.end
            })
            || x.slots.windows(2).any(|pair| {
                pair[1].window.end - pair[0].window.end != period
                    || pair[1].window.start != pair[0].window.end
            })
        {
            return Err(Quality::Unaligned);
        }
        let (u, v) = (returns(&x)?, returns(&y)?);
        let previous = pearson(&u[..4], &v[..4])?;
        let correlation = pearson(&u[1..], &v[1..])?;
        let stable =
            previous.signum() == correlation.signum() && (previous - correlation).abs() <= 0.2;
        Ok(Factor::ready(
            x.known.max(y.known),
            Link {
                end: x.end,
                lag: p.lag,
                period,
                pairs: 4,
                previous,
                correlation,
                stable,
            },
        ))
    };
    compute().unwrap_or_else(|q| Factor::absent(q, Some(a.decision)))
}
