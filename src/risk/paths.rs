//! Переоценка на общем наборе траекторий. Единицы и допущения — docs/P7.md.
use super::{money, summarize, validate_weights, Stats, Variants, BPS, TAIL};
use crate::portfolio::{self, Portfolio, PPM};
use std::collections::BTreeMap;

pub const METHOD: &str = "paths/1";
const SCALE: i128 = PPM as i128;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Portfolio(portfolio::Error),
    Arithmetic(super::Error),
    InvalidPlan,
    IncompatiblePath,
    MissingMarketData,
}

impl From<portfolio::Error> for Error {
    fn from(e: portfolio::Error) -> Self {
        Self::Portfolio(e)
    }
}
impl From<super::Error> for Error {
    fn from(e: super::Error) -> Self {
        Self::Arithmetic(e)
    }
}
const OVERFLOW: Error = Error::Arithmetic(super::Error::Overflow);

/// Цены и денежные расходы в младших единицах валюты инструмента.
/// Лимит обеспечения задаётся в базовой валюте.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub instrument: String,
    /// Обязателен для траекторий из журнала, включая срезы с одинаковым временем.
    pub batch: Option<i64>,
    pub decision: i64,
    pub due: i64,
    pub lots: i64,
    pub buy_slip_per_lot: i64,
    pub sell_slip_per_lot: i64,
    pub borrow_per_short_lot: i64,
    pub long_floor: Option<i64>,
    pub short_ceiling: Option<i64>,
    pub max_lots: Option<u64>,
    pub borrow_available: Option<bool>,
    pub margin_bps: Option<u32>,
    pub collateral_minor: Option<i64>,
}

/// Выплата в текущей точке на единицу, право на неё возникает перед выходом.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub price_minor: i64,
    pub income_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Point {
    pub at: i64,
    pub marks: BTreeMap<String, Mark>,
    /// Включает все валюты, кроме базовой.
    pub fx_ppm: BTreeMap<String, i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Path {
    pub decision: i64,
    pub points: Vec<Point>,
}

/// Источник исторической траектории. Для самостоятельного сценария его нет.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origin {
    pub batch: i64,
    pub contact_batch: i64,
    pub fact_batch: i64,
    pub portfolio_revision: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Weighted {
    pub weight_bps: u16,
    pub path: Path,
    pub origin: Option<Origin>,
}

impl Weighted {
    /// Один инструмент, одна валюта, без выплат.
    pub fn single(plan: &Plan, weight_bps: u16, price_minor: i64) -> Self {
        Self {
            weight_bps,
            path: Path {
                decision: plan.decision,
                points: vec![Point {
                    at: plan.due,
                    marks: BTreeMap::from([(
                        plan.instrument.clone(),
                        Mark {
                            price_minor,
                            income_minor: 0,
                        },
                    )]),
                    fx_ppm: BTreeMap::new(),
                }],
            },
            origin: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Allowed,
    Unknown,
    Blocked,
}

impl Status {
    fn check(rule: Option<bool>) -> Self {
        match rule {
            None => Self::Unknown,
            Some(true) => Self::Allowed,
            Some(false) => Self::Blocked,
        }
    }
}

/// Для обеспечения берём максимум потребности по всем наблюдаемым точкам.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub required_minor: Option<i64>,
    pub volume: Status,
    pub borrow: Status,
    pub collateral: Status,
}

impl Limits {
    pub fn status(&self) -> Status {
        let checks = [self.volume, self.borrow, self.collateral];
        if checks.contains(&Status::Blocked) {
            Status::Blocked
        } else if checks.contains(&Status::Unknown) {
            Status::Unknown
        } else {
            Status::Allowed
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transition {
    pub initial_lots: i64,
    pub delta_lots: i64,
    pub target_lots: i64,
    pub currency: String,
    pub turnover_minor: i64,
    pub fee_minor: i64,
    pub slippage_minor: i64,
    pub borrow_minor: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    pub at: i64,
    pub price_minor: i64,
    pub close: Transition,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub pnl: i64,
    pub required_minor: Option<i64>,
    pub exit: Option<Exit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evaluation {
    pub transition: Transition,
    /// Порядок исходов совпадает с порядком входного набора.
    pub outcomes: Vec<Outcome>,
    pub tail_bps: Vec<u16>,
    pub stats: Stats,
    pub delta_es95: i64,
    pub limits: Limits,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stress {
    pub transition: Transition,
    pub outcome: Outcome,
    pub limits: Limits,
}

impl Plan {
    fn initial(&self, portfolio: &Portfolio) -> Result<i64, Error> {
        portfolio.value_at(self.decision)?;
        let mut initial = None;
        for pos in portfolio.balances.iter().flat_map(|b| &b.positions) {
            if pos.instrument == self.instrument {
                initial = Some(pos.lots);
            } else if pos.lots < 0 {
                // Тариф займа задан только для выбранного инструмента.
                return Err(Error::InvalidPlan);
            }
        }
        if self.due <= self.decision
            || self.lots <= 0
            || self.buy_slip_per_lot < 0
            || self.sell_slip_per_lot < 0
            || self.borrow_per_short_lot < 0
            || self.collateral_minor.is_some_and(|c| c < 0)
            || self.long_floor.is_some_and(|p| p <= 0)
            || self.short_ceiling.is_some_and(|p| p <= 0)
        {
            return Err(Error::InvalidPlan);
        }
        initial.ok_or_else(|| {
            Error::Portfolio(portfolio::Error::UnknownInstrument(self.instrument.clone()))
        })
    }

    fn transition(
        &self,
        source: &Portfolio,
        target: i64,
    ) -> Result<(Transition, Portfolio), Error> {
        let mut preview = source.preview_at(self.decision, &self.instrument, target)?;
        let rate = if preview.delta_lots < 0 {
            self.sell_slip_per_lot
        } else {
            self.buy_slip_per_lot
        };
        let slippage_minor = preview
            .delta_lots
            .checked_abs()
            .and_then(|n| n.checked_mul(rate))
            .ok_or(OVERFLOW)?;
        let borrow_minor = target
            .min(0)
            .checked_mul(-self.borrow_per_short_lot)
            .ok_or(OVERFLOW)?;
        let b = preview
            .after
            .balances
            .iter_mut()
            .find(|b| b.currency == preview.currency)
            .ok_or(Error::MissingMarketData)?;
        b.cash_minor = b
            .cash_minor
            .checked_sub(slippage_minor)
            .and_then(|n| n.checked_sub(borrow_minor))
            .ok_or(OVERFLOW)?;
        Ok((
            Transition {
                initial_lots: target - preview.delta_lots,
                delta_lots: preview.delta_lots,
                target_lots: target,
                currency: preview.currency,
                turnover_minor: preview.turnover_minor,
                fee_minor: preview.fee_minor,
                slippage_minor,
                borrow_minor,
            },
            preview.after,
        ))
    }

    fn limits(&self, target: i64, required_minor: Option<i64>) -> Limits {
        Limits {
            required_minor,
            volume: Status::check(self.max_lots.map(|m| target.unsigned_abs() <= m)),
            borrow: if target >= 0 {
                Status::Allowed
            } else {
                Status::check(self.borrow_available)
            },
            collateral: Status::check(
                required_minor
                    .zip(self.collateral_minor)
                    .map(|(r, c)| r <= c),
            ),
        }
    }

    // Валовая стоимость всех позиций без взаимозачёта. Изменение стоимости
    // счёта влияет на свободное обеспечение, в том числе перед выходом.
    fn observe(&self, p: &Portfolio, before: i128, peak: &mut Option<i64>) -> Result<i128, Error> {
        let pnl = p
            .value_ppm_at(self.decision)?
            .checked_sub(before)
            .ok_or(OVERFLOW)?;
        if let Some(rate) = self.margin_bps {
            let mut gross = 0_i128;
            for balance in &p.balances {
                let fx = i128::from(balance.fx_ppm.ok_or(Error::MissingMarketData)?);
                for position in &balance.positions {
                    let value = i128::from(position.value_minor()?).abs();
                    gross = gross.checked_add(value * fx).ok_or(OVERFLOW)?;
                }
            }
            let need = gross
                .checked_mul(i128::from(rate))
                .and_then(|m| m.checked_sub(pnl.checked_mul(BPS)?))
                .ok_or(OVERFLOW)?
                .max(0);
            let unit = BPS * SCALE;
            let ceiling = i64::try_from(need.checked_add(unit - 1).ok_or(OVERFLOW)? / unit)
                .map_err(|_| OVERFLOW)?;
            *peak = Some(ceiling.max(peak.unwrap_or(0)));
        }
        Ok(pnl)
    }

    fn simulate(
        &self,
        start: &Portfolio,
        before: i128,
        target: i64,
        path: &Path,
    ) -> Result<(Outcome, i128), Error> {
        if path.decision != self.decision || path.points.last().map(|p| p.at) != Some(self.due) {
            return Err(Error::IncompatiblePath);
        }
        let mut current = start.clone();
        let mut peak = None;
        let mut exit = None;
        let mut previous = path.decision;
        let mut pnl = self.observe(&current, before, &mut peak)?;
        for point in &path.points {
            if point.at <= previous {
                return Err(Error::IncompatiblePath);
            }
            previous = point.at;
            point.apply(&mut current)?;
            pnl = self.observe(&current, before, &mut peak)?;
            let price = point.marks[&self.instrument].price_minor;
            if exit.is_none()
                && ((target > 0 && self.long_floor.is_some_and(|x| price <= x))
                    || (target < 0 && self.short_ceiling.is_some_and(|x| price >= x)))
            {
                let (close, after) = self.transition(&current, 0)?;
                current = after;
                exit = Some(Exit {
                    at: point.at,
                    price_minor: price,
                    close,
                });
                pnl = self.observe(&current, before, &mut peak)?;
            }
        }
        Ok((
            Outcome {
                pnl: money(pnl, SCALE)?,
                required_minor: peak,
                exit,
            },
            pnl,
        ))
    }
}

impl Point {
    fn apply(&self, p: &mut Portfolio) -> Result<(), Error> {
        if self.fx_ppm.len() + 1 != p.balances.len()
            || self.marks.len() != p.balances.iter().map(|b| b.positions.len()).sum::<usize>()
        {
            return Err(Error::MissingMarketData);
        }
        for b in &mut p.balances {
            if b.currency != p.base {
                b.fx_ppm = Some(
                    *self
                        .fx_ppm
                        .get(&b.currency)
                        .ok_or(Error::MissingMarketData)?,
                );
            }
            let mut cash = i128::from(b.cash_minor);
            for pos in &mut b.positions {
                let mark = self
                    .marks
                    .get(&pos.instrument)
                    .ok_or(Error::MissingMarketData)?;
                pos.price_minor = Some(mark.price_minor);
                let income = i128::from(mark.income_minor) * i128::from(pos.units(pos.lots)?);
                cash = cash.checked_add(income).ok_or(OVERFLOW)?;
            }
            b.cash_minor = cash.try_into().map_err(|_| OVERFLOW)?;
        }
        Ok(())
    }
}

fn variants<T>(
    plan: &Plan,
    initial: i64,
    run: impl Fn(i64) -> Result<T, Error>,
) -> Result<Variants<T>, Error> {
    Ok(Variants {
        hold: run(initial)?,
        long: run(plan.lots)?,
        short: run(-plan.lots)?,
    })
}

/// Веса только для вероятностных траекторий. Сравнение и выход в ноль
/// используют один и тот же расчёт ES с вычитанием до округления.
pub fn compare(
    portfolio: &Portfolio,
    plan: &Plan,
    cases: &[Weighted],
) -> Result<Variants<Evaluation>, Error> {
    let initial = plan.initial(portfolio)?;
    validate_cases(portfolio, plan, cases)?;
    let base = portfolio.value_ppm_at(plan.decision)?;
    let mut ranked = variants(plan, initial, |target| {
        evaluate(portfolio, base, plan, target, cases)
    })?;
    ranked.long.0.delta_es95 = delta(ranked.long.1, ranked.hold.1)?;
    ranked.short.0.delta_es95 = delta(ranked.short.1, ranked.hold.1)?;
    Ok(Variants {
        hold: ranked.hold.0,
        long: ranked.long.0,
        short: ranked.short.0,
    })
}

pub fn close(portfolio: &Portfolio, plan: &Plan, cases: &[Weighted]) -> Result<Evaluation, Error> {
    let initial = plan.initial(portfolio)?;
    validate_cases(portfolio, plan, cases)?;
    let base = portfolio.value_ppm_at(plan.decision)?;
    let (_, reference) = evaluate(portfolio, base, plan, initial, cases)?;
    let (mut flat, tail) = evaluate(portfolio, base, plan, 0, cases)?;
    flat.delta_es95 = delta(tail, reference)?;
    Ok(flat)
}

fn delta(tail: i128, reference: i128) -> Result<i64, Error> {
    Ok(money(
        tail.checked_sub(reference).ok_or(OVERFLOW)?,
        SCALE * i128::from(TAIL),
    )?)
}

fn validate_cases(p: &Portfolio, plan: &Plan, cases: &[Weighted]) -> Result<(), Error> {
    validate_weights(cases.iter().map(|c| c.weight_bps))?;
    let batch = cases[0].origin.map(|o| o.batch);
    if batch.is_some() && batch != plan.batch {
        return Err(Error::IncompatiblePath);
    }
    let mut seen = std::collections::BTreeSet::new();
    for case in cases {
        if case.origin.map(|o| o.batch) != batch
            || case.origin.is_some_and(|o| {
                o.portfolio_revision != p.revision
                    || o.contact_batch <= 0
                    || o.fact_batch <= o.contact_batch
                    || o.fact_batch > o.batch
                    || !seen.insert(o.contact_batch)
            })
        {
            return Err(Error::IncompatiblePath);
        }
    }
    Ok(())
}

fn evaluate(
    portfolio: &Portfolio,
    base: i128,
    plan: &Plan,
    target: i64,
    cases: &[Weighted],
) -> Result<(Evaluation, i128), Error> {
    let (transition, start) = plan.transition(portfolio, target)?;
    let mut outcomes = Vec::with_capacity(cases.len());
    let mut pnl = Vec::with_capacity(cases.len());
    for case in cases {
        let (outcome, value) = plan.simulate(&start, base, target, &case.path)?;
        outcomes.push(outcome);
        pnl.push((value, case.weight_bps));
    }
    let mut tail_bps = vec![0; cases.len()];
    let (stats, tail) = summarize(pnl.into_iter(), SCALE, |i, w| tail_bps[i] = w)?;
    let limits = plan.limits(
        target,
        outcomes.iter().filter_map(|o| o.required_minor).max(),
    );
    Ok((
        Evaluation {
            transition,
            outcomes,
            tail_bps,
            stats,
            delta_es95: 0,
            limits,
        },
        tail,
    ))
}

/// Ручной стресс не принимает вес и не рассчитывает распределение.
pub fn stress(portfolio: &Portfolio, plan: &Plan, path: &Path) -> Result<Variants<Stress>, Error> {
    let initial = plan.initial(portfolio)?;
    let base = portfolio.value_ppm_at(plan.decision)?;
    variants(plan, initial, |target| {
        stress_at(portfolio, plan, path, base, target)
    })
}

/// Вариант отдельного ручного стресса при полном закрытии.
pub fn stress_close(portfolio: &Portfolio, plan: &Plan, path: &Path) -> Result<Stress, Error> {
    plan.initial(portfolio)?;
    stress_at(
        portfolio,
        plan,
        path,
        portfolio.value_ppm_at(plan.decision)?,
        0,
    )
}

fn stress_at(
    portfolio: &Portfolio,
    plan: &Plan,
    path: &Path,
    base: i128,
    target: i64,
) -> Result<Stress, Error> {
    let (transition, start) = plan.transition(portfolio, target)?;
    let (outcome, _) = plan.simulate(&start, base, target, path)?;
    let limits = plan.limits(target, outcome.required_minor);
    Ok(Stress {
        transition,
        outcome,
        limits,
    })
}

mod history;
pub use history::history;
