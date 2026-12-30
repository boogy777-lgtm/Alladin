//! R01, R04 и клин на одном упорядоченном ряду закрытых свечей.
use crate::frames::Closed;
use serde::{Deserialize, Serialize};

pub const METHOD: &str = "geometry/1";
/// Доли направленного движения в тысячных.
pub const RATIOS: [i128; 7] = [236, 382, 500, 618, 786, 1272, 1618];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    High,
    Low,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Direction {
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Pivot {
    pub kind: Kind,
    pub price: i64,
    pub ts: i64,
    pub end: i64,
    /// Закрытие соседней свечи справа.
    pub confirmed: i64,
    /// Когда фактически получены все входы, включая правую свечу.
    pub known: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PriceAction {
    pub closed: i64,
    pub known: i64,
    pub body: i128,
    pub range: u64,
    pub high_change: Option<i128>,
    pub low_change: Option<i128>,
    /// Первое закрытие за подтверждённым максимумом или минимумом.
    pub breach: Option<Kind>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Fibonacci {
    pub anchors: [Pivot; 2],
    pub direction: Direction,
    pub known: i64,
    /// Цена в тысячных долях входной единицы, порядок соответствует RATIOS.
    pub levels: [i128; 7],
}

/// Числитель и положительный знаменатель без сокращения и округления.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ratio(pub i128, pub i128);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Section {
    pub upper: Ratio,
    pub lower: Ratio,
    pub width: Ratio,
    pub relative_width: Ratio,
    pub seconds_to_apex: Ratio,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Wedge {
    pub upper: [Pivot; 2],
    pub lower: [Pivot; 2],
    pub confirmed: i64,
    pub known: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Exit {
    pub wedge: Wedge,
    pub direction: Direction,
    pub closed: i64,
    pub known: i64,
}

fn diff(a: i64, b: i64) -> i128 {
    i128::from(a) - i128::from(b)
}

impl Wedge {
    /// Цена на секунду UTC. Сначала верхняя, затем нижняя прямая.
    pub fn slopes(&self) -> [Ratio; 2] {
        [self.upper, self.lower].map(|[a, b]| Ratio(diff(b.price, a.price), diff(b.end, a.end)))
    }

    /// Ширина линейна по времени. При сужении достаточно проверить её знак
    /// в правом конце. Точка пересечения и продолжение за ней исключены.
    pub fn section(&self, at: i64) -> Option<Section> {
        if at < self.confirmed {
            return None;
        }
        let [u, l] = self.slopes();
        if u.1 <= 0 || l.1 <= 0 || u.0 == 0 || u.0.signum() != l.0.signum() {
            return None;
        }
        let rate = l.0.checked_mul(u.1)?.checked_sub(u.0.checked_mul(l.1)?)?;
        if rate <= 0 {
            return None;
        }
        let project = |p: Pivot, slope: Ratio| {
            let movement = slope.0.checked_mul(diff(at, p.end))?;
            Some(Ratio(
                i128::from(p.price)
                    .checked_mul(slope.1)?
                    .checked_add(movement)?,
                slope.1,
            ))
        };
        let upper = project(self.upper[0], u)?;
        let lower = project(self.lower[0], l)?;
        let width = upper
            .0
            .checked_mul(l.1)?
            .checked_sub(lower.0.checked_mul(u.1)?)?;
        if width <= 0 {
            return None;
        }
        let start = self.upper[0].end.min(self.lower[0].end);
        let initial = width.checked_add(rate.checked_mul(diff(at, start))?)?;
        Some(Section {
            upper,
            lower,
            width: Ratio(width, u.1.checked_mul(l.1)?),
            relative_width: Ratio(width, initial),
            seconds_to_apex: Ratio(width, rate),
        })
    }

    fn from_pivots([a, b, c, d]: [Option<Pivot>; 4], close: i64) -> Option<Self> {
        let (a, b, c, d) = (a?, b?, c?, d?);
        let (upper, lower) = match a.kind {
            Kind::High => ([a, c], [b, d]),
            Kind::Low => ([b, d], [a, c]),
        };
        let wedge = Self {
            upper,
            lower,
            confirmed: d.confirmed,
            known: d.known,
        };
        wedge
            .section(d.confirmed)?
            .outside(close)
            .is_none()
            .then_some(wedge)
    }
}

impl Section {
    /// Строгий выход по закрытию. Касание прямой остаётся внутри клина.
    pub fn outside(self, close: i64) -> Option<Direction> {
        if i128::from(close).checked_mul(self.upper.1)? > self.upper.0 {
            Some(Direction::Up)
        } else if i128::from(close).checked_mul(self.lower.1)? < self.lower.0 {
            Some(Direction::Down)
        } else {
            None
        }
    }
}

#[derive(Clone, Default, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Structure {
    left: Option<Closed>,
    last: Option<Closed>,
    pivots: [Option<Pivot>; 4],
    broken: [bool; 2],
    price: Option<PriceAction>,
    wedge: Option<Wedge>,
    last_exit: Option<Exit>,
}

impl Structure {
    pub(crate) fn last_bar(&self) -> Option<crate::analysis::Bar> {
        self.last.map(|c| c.bar)
    }

    pub fn price(&self) -> Option<PriceAction> {
        self.price
    }

    pub fn pivot(&self) -> Option<Pivot> {
        self.pivots[3]
    }

    pub fn pivots(&self) -> impl DoubleEndedIterator<Item = Pivot> + '_ {
        self.pivots.iter().flatten().copied()
    }

    pub fn wedge(&self) -> Option<&Wedge> {
        self.wedge.as_ref()
    }

    pub fn last_exit(&self) -> Option<&Exit> {
        self.last_exit.as_ref()
    }

    pub fn fibonacci(&self) -> Option<Fibonacci> {
        let (a, b) = (self.pivots[2]?, self.pivots[3]?);
        let movement = diff(b.price, a.price);
        let direction = match b.kind {
            Kind::High if movement > 0 => Direction::Up,
            Kind::Low if movement < 0 => Direction::Down,
            _ => return None,
        };
        let levels = RATIOS.map(|r| {
            if r < 1000 {
                i128::from(b.price) * 1000 - movement * r
            } else {
                i128::from(a.price) * 1000 + movement * r
            }
        });
        Some(Fibonacci {
            anchors: [a, b],
            direction,
            known: b.known,
            levels,
        })
    }

    pub fn push(&mut self, candle: Closed) -> Result<(), String> {
        let candle = candle.after(self.last)?;
        let b = candle.bar;
        // Сначала проверяются уровни, уже известные на предыдущем шаге.
        let mut breach = None;
        for p in self.pivots.into_iter().rev().take(2).flatten() {
            let crossed = match p.kind {
                Kind::High => b.close > p.price,
                Kind::Low => b.close < p.price,
            };
            if crossed && !self.broken[p.kind as usize] {
                self.broken[p.kind as usize] = true;
                breach = Some(p.kind);
            }
        }
        self.price = Some(PriceAction {
            closed: candle.end,
            known: candle.known,
            body: diff(b.close, b.open),
            range: b.high.abs_diff(b.low),
            high_change: self.last.map(|v| diff(b.high, v.bar.high)),
            low_change: self.last.map(|v| diff(b.low, v.bar.low)),
            breach,
        });
        if let Some(wedge) = self.wedge.take() {
            if let Some(section) = wedge.section(candle.end) {
                if let Some(direction) = section.outside(b.close) {
                    self.last_exit = Some(Exit {
                        wedge,
                        direction,
                        closed: candle.end,
                        known: candle.known,
                    });
                } else {
                    self.wedge = Some(wedge);
                }
            }
        }
        if let (Some(left), Some(mid)) = (self.left, self.last) {
            let high = mid.bar.high > left.bar.high.max(b.high);
            let low = mid.bar.low < left.bar.low.min(b.low);
            // У внешней свечи с двумя экстремумами порядок неизвестен.
            if high != low {
                let (kind, price) = if high {
                    (Kind::High, mid.bar.high)
                } else {
                    (Kind::Low, mid.bar.low)
                };
                if self.pivot().is_none_or(|p| p.kind != kind) {
                    self.pivots.rotate_left(1);
                }
                self.pivots[3] = Some(Pivot {
                    kind,
                    price,
                    ts: mid.bar.ts,
                    end: mid.end,
                    confirmed: candle.end,
                    known: candle.known,
                });
                self.broken[kind as usize] = false;
                self.wedge = Wedge::from_pivots(self.pivots, b.close);
            }
        }
        self.left = self.last;
        self.last = Some(candle);
        Ok(())
    }
}
