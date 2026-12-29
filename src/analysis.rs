//! One closed series per report. The caller checks calendar continuity and availability.
use serde::{Deserialize, Serialize};
use std::fmt;

const PERIOD: u64 = 200;
const SCALE: i128 = 1_000_000;
const HORIZON: u8 = 12;
const DISTANCE: i128 = 10;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    pub ts: i64,
    pub open: i64,
    pub high: i64,
    pub low: i64,
    pub close: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum Reaction {
    Pending,
    Bounce,
    Break,
    Timeout,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum Path {
    Pending,
    Target,
    Stop,
    Ambiguous,
    Timeout,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Episode {
    contact_ts: i64,
    zone_microticks: [i128; 2],
    bars_seen: u8,
    pierced: bool,
    returned: bool,
    previous_below: bool,
    reaction: Reaction,
    entry: Option<i64>,
    path: Path,
}

impl Episode {
    fn done(&self) -> bool {
        self.reaction != Reaction::Pending && self.path != Path::Pending
    }

    fn observe(&mut self, bar: Bar) {
        if self.reaction == Reaction::Pending {
            let [lo, hi] = self.zone_microticks;
            let close = i128::from(bar.close) * SCALE;
            self.pierced |= i128::from(bar.low) * SCALE < lo;
            self.returned |= self.pierced && close >= lo;
            self.reaction = if close > hi {
                Reaction::Bounce
            } else if close < lo && self.previous_below {
                Reaction::Break
            } else if self.bars_seen + 1 == HORIZON {
                Reaction::Timeout
            } else {
                Reaction::Pending
            };
            self.previous_below = close < lo;
        }
        // The contact is known only at its close. Its high and low cannot fill the plan.
        if self.bars_seen > 0 && self.path == Path::Pending {
            let entry = *self.entry.get_or_insert(bar.open);
            self.path = first_hit(bar, entry);
            if self.path == Path::Pending && self.bars_seen == HORIZON {
                self.path = Path::Timeout;
            }
        }
        self.bars_seen += 1;
    }
}

fn first_hit(bar: Bar, entry: i64) -> Path {
    let delta = |price: i64| i128::from(price) - i128::from(entry);
    if delta(bar.open) >= DISTANCE {
        return Path::Target;
    }
    if delta(bar.open) <= -DISTANCE {
        return Path::Stop;
    }
    match (delta(bar.high) >= DISTANCE, delta(bar.low) <= -DISTANCE) {
        (true, true) => Path::Ambiguous,
        (true, false) => Path::Target,
        (false, true) => Path::Stop,
        (false, false) => Path::Pending,
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub bars: u64,
    pub last_ts: Option<i64>,
    pub ema200_microticks: Option<i128>,
    warmup_sum: i128,
    fixed: Option<[i64; 2]>,
    armed: bool,
    pub gaps: u64,
    pub contacts: u64,
    pub bounces: u64,
    pub breaks: u64,
    pub returns: u64,
    pub reaction_timeouts: u64,
    pub targets: u64,
    pub stops: u64,
    pub ambiguous: u64,
    pub path_timeouts: u64,
    last: Option<Episode>,
}

impl Report {
    pub fn fixed(low: i64, high: i64) -> Result<Self, String> {
        if low > high {
            return Err("invalid support zone".into());
        }
        Ok(Self {
            fixed: Some([low, high]),
            ..Self::default()
        })
    }

    pub fn push(&mut self, bar: Bar) -> Result<(), String> {
        if self.last_ts.is_some_and(|ts| ts >= bar.ts) {
            return Err(format!("non-increasing bar timestamp {}", bar.ts));
        }
        if bar.low > bar.open.min(bar.close) || bar.high < bar.open.max(bar.close) {
            return Err(format!("invalid OHLC at {}", bar.ts));
        }
        // Freeze the previous EMA before the current close can move it.
        let zone = self
            .fixed
            .map(|z| z.map(|p| i128::from(p) * SCALE))
            .or_else(|| self.ema200_microticks.map(|v| [v - SCALE, v + SCALE]));
        if let Some(zone) = zone {
            self.observe(bar, zone);
        }
        self.bars += 1;
        self.last_ts = Some(bar.ts);
        let price = i128::from(bar.close) * SCALE;
        if let Some(ema) = self.ema200_microticks {
            // Round signed increments to nearest microtick. 201 is odd, so ties cannot occur.
            let divisor = i128::from(PERIOD + 1);
            self.ema200_microticks =
                Some(ema + (2 * (price - ema) + divisor / 2).div_euclid(divisor));
        } else {
            self.warmup_sum += price;
            if self.bars == PERIOD {
                self.ema200_microticks = Some(self.warmup_sum / i128::from(PERIOD));
                self.warmup_sum = 0;
            }
        }
        Ok(())
    }

    fn observe(&mut self, bar: Bar, zone: [i128; 2]) {
        if self.last.as_ref().is_none_or(Episode::done) {
            if i128::from(bar.low) * SCALE > zone[1] {
                self.armed = true;
                return;
            }
            if !std::mem::take(&mut self.armed) {
                return;
            }
            if i128::from(bar.high) * SCALE < zone[0] {
                self.gaps += 1;
                return;
            }
            self.contacts += 1;
            self.last = Some(Episode {
                contact_ts: bar.ts,
                zone_microticks: zone,
                bars_seen: 0,
                pierced: false,
                returned: false,
                previous_below: false,
                reaction: Reaction::Pending,
                entry: None,
                path: Path::Pending,
            });
        }
        let ep = self.last.as_mut().expect("a contact is in progress");
        let (old_reaction, old_path, returned) = (ep.reaction, ep.path, ep.returned);
        ep.observe(bar);
        if !returned && ep.returned {
            self.returns += 1;
        }
        if old_reaction != ep.reaction {
            match ep.reaction {
                Reaction::Bounce => self.bounces += 1,
                Reaction::Break => self.breaks += 1,
                Reaction::Timeout => self.reaction_timeouts += 1,
                Reaction::Pending => unreachable!(),
            }
        }
        if old_path != ep.path {
            match ep.path {
                Path::Target => self.targets += 1,
                Path::Stop => self.stops += 1,
                Path::Ambiguous => self.ambiguous += 1,
                Path::Timeout => self.path_timeouts += 1,
                Path::Pending => unreachable!(),
            }
        }
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&serde_json::to_string(self).map_err(|_| fmt::Error)?)
    }
}

pub fn analyze(bars: &[Bar]) -> Result<Report, String> {
    let mut report = Report::default();
    for &bar in bars {
        report.push(bar)?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar(i: i64, open: i64, high: i64, low: i64, close: i64) -> Bar {
        Bar {
            ts: i * 300,
            open,
            high,
            low,
            close,
        }
    }

    fn flat(i: i64, price: i64) -> Bar {
        bar(i, price, price, price, price)
    }

    fn armed() -> Report {
        let mut r = Report::fixed(99, 101).unwrap();
        r.push(flat(0, 105)).unwrap();
        r
    }

    #[test]
    fn sma_seed_and_previous_ema_only() {
        let mut rows: Vec<_> = (0..199).map(|i| flat(i, 1000)).collect();
        assert_eq!(analyze(&rows).unwrap().ema200_microticks, None);
        rows.push(flat(199, 1000));
        assert_eq!(
            analyze(&rows).unwrap().ema200_microticks,
            Some(1000 * SCALE)
        );
        rows.push(bar(200, 1010, 1011, 1009, 1010));
        rows.push(bar(201, 1010, 1012, 1000, 1005));
        let r = analyze(&rows).unwrap();
        assert_eq!((r.contacts, r.bounces, r.targets), (1, 1, 0));
        let ep = r.last.unwrap();
        assert_eq!(ep.zone_microticks, [999099502, 1001099502]);
        assert_eq!(ep.entry, None);
        rows.push(bar(202, 1005, 1018, 1004, 1015));
        assert_eq!(analyze(&rows).unwrap().targets, 1);
    }

    #[test]
    fn restart_preserves_pending_reaction_and_path() {
        let mut r = armed();
        r.push(bar(1, 105, 107, 96, 98)).unwrap();
        assert_eq!((r.breaks, r.returns), (0, 0));
        let mut resumed: Report = serde_json::from_str(&r.to_string()).unwrap();
        for row in [bar(2, 98, 102, 95, 99), bar(3, 99, 108, 99, 102)] {
            r.push(row).unwrap();
            resumed.push(row).unwrap();
        }
        assert_eq!(r, resumed);
        assert_eq!((r.contacts, r.returns, r.bounces, r.targets), (1, 1, 1, 1));
        r.push(flat(4, 100)).unwrap();
        assert_eq!(r.contacts, 1);
        r.push(flat(5, 102)).unwrap();
        r.push(flat(6, 100)).unwrap();
        assert_eq!(r.contacts, 2);
    }

    #[test]
    fn crossing_and_touching_are_different() {
        let mut r = armed();
        r.push(flat(1, 98)).unwrap();
        assert_eq!((r.gaps, r.contacts), (1, 0));
        r.push(flat(2, 104)).unwrap();
        r.push(bar(3, 104, 104, 97, 98)).unwrap();
        r.push(bar(4, 98, 108, 88, 98)).unwrap();
        assert_eq!((r.breaks, r.returns, r.ambiguous), (1, 0, 1));
        r.push(flat(5, 105)).unwrap();
        assert_eq!((r.targets, r.stops, r.returns), (0, 0, 0));
    }

    #[test]
    fn first_known_open_precedes_extrema_and_overflow_is_avoided() {
        assert_eq!(first_hit(bar(1, 112, 115, 80, 91), 100), Path::Target);
        assert_eq!(first_hit(bar(1, 90, 115, 80, 91), 100), Path::Stop);
        assert_eq!(first_hit(bar(1, 100, 109, 90, 95), 100), Path::Stop);
        assert_eq!(first_hit(flat(1, i64::MAX), i64::MIN), Path::Target);
        assert_eq!(first_hit(flat(1, i64::MAX), i64::MAX), Path::Pending);
    }

    #[test]
    fn equal_boundaries_and_partial_windows() {
        let mut r = armed();
        for i in 1..HORIZON {
            r.push(flat(i.into(), if i % 2 == 0 { 99 } else { 101 }))
                .unwrap();
        }
        assert_eq!(
            (r.contacts, r.returns, r.breaks, r.reaction_timeouts),
            (1, 0, 0, 0)
        );
        r.push(flat(12, 100)).unwrap();
        assert_eq!((r.reaction_timeouts, r.path_timeouts), (1, 0));
        r.push(flat(13, 100)).unwrap();
        assert_eq!((r.reaction_timeouts, r.path_timeouts), (1, 1));
    }

    #[test]
    fn invalid_bars_do_not_mutate_state() {
        assert!(Report::fixed(101, 100).is_err());
        let mut r = armed();
        let before = r.clone();
        assert!(r.push(flat(0, 105)).is_err());
        assert!(r.push(bar(1, 100, 98, 95, 96)).is_err());
        assert_eq!(r, before);
    }
}
