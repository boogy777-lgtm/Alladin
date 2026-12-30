//! Переоценка одной новой линейной позиции. Условия и единицы описаны в docs/RISK.md.

pub mod paths;

const BPS: i128 = 10_000;
const TAIL: u16 = 500;

/// Все денежные поля выражены в одной целой единице, например в копейках.
#[derive(Clone, Copy, Debug)]
pub struct Trade {
    pub notional: i64,
    pub long_cost: i64,
    pub short_cost: i64,
}

/// Связанные изменения на одном горизонте. У стресса нет вероятности.
#[derive(Clone, Copy, Debug)]
pub struct Shock {
    pub return_bps: i32,
    pub basket_pnl: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct Scenario {
    pub weight_bps: u16,
    pub shock: Shock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Variants<T> {
    pub hold: T,
    pub long: T,
    pub short: T,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stats {
    pub expected_pnl: i64,
    pub loss_bps: u16,
    pub es95: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Assessment {
    pub trade: Option<Stats>,
    pub portfolio: Stats,
    pub delta_es95: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidTrade,
    InvalidReturn,
    InvalidWeights,
    Overflow,
}

// Округление только на выходе. Ровно половину округляем от нуля.
fn money(n: i128, denominator: i128) -> Result<i64, Error> {
    let half = denominator / 2;
    let adjusted = n
        .checked_add(if n < 0 { -half } else { half })
        .ok_or(Error::Overflow)?;
    i64::try_from(adjusted / denominator).map_err(|_| Error::Overflow)
}

// Результаты отдельно для корзины и двух сторон сделки в долях 1/10000.
// i64 × i32 и i64 × 10000 точно помещаются в i128 даже после сложения.
fn reprice(t: Trade, s: Shock) -> Result<(i128, i128, i128), Error> {
    if t.notional <= 0 || t.long_cost < 0 || t.short_cost < 0 {
        return Err(Error::InvalidTrade);
    }
    if s.return_bps < -10_000 {
        return Err(Error::InvalidReturn);
    }
    let gross = i128::from(t.notional) * i128::from(s.return_bps);
    Ok((
        i128::from(s.basket_pnl) * BPS,
        gross - i128::from(t.long_cost) * BPS,
        -gross - i128::from(t.short_cost) * BPS,
    ))
}

/// Результат всего портфеля в заданном стрессе. Распределение не требуется.
pub fn stress(t: Trade, s: Shock) -> Result<Variants<i64>, Error> {
    let (basket, long, short) = reprice(t, s)?;
    Ok(Variants {
        hold: s.basket_pnl,
        long: money(basket + long, BPS)?,
        short: money(basket + short, BPS)?,
    })
}

const TAIL_SCALE: i128 = BPS * TAIL as i128;

// Возвращаем и числитель ES, чтобы вычислить разность до округления.
fn stats(rows: Vec<(i128, u16)>) -> Result<(Stats, i128), Error> {
    summarize(rows.into_iter(), BPS, |_, _| {})
}

fn summarize(
    rows: impl Iterator<Item = (i128, u16)>,
    scale: i128,
    mut record_tail: impl FnMut(usize, u16),
) -> Result<(Stats, i128), Error> {
    let mut ranked: Vec<_> = rows.enumerate().collect();
    ranked.sort_unstable_by_key(|&(index, (pnl, _))| (pnl, index));
    let (mut expected, mut tail, mut loss_bps, mut left) = (0_i128, 0_i128, 0_u16, TAIL);
    for (i, (pnl, weight)) in ranked {
        if pnl < 0 {
            loss_bps += weight; // сумма всех весов проверена до расчёта
        }
        let take = left.min(weight);
        left -= take;
        record_tail(i, take);
        expected = expected
            .checked_add(pnl.checked_mul(i128::from(weight)).ok_or(Error::Overflow)?)
            .ok_or(Error::Overflow)?;
        tail = tail
            .checked_sub(pnl.checked_mul(i128::from(take)).ok_or(Error::Overflow)?)
            .ok_or(Error::Overflow)?;
    }
    let result = Stats {
        expected_pnl: money(expected, scale * BPS)?,
        loss_bps,
        es95: money(tail, scale * i128::from(TAIL))?,
    };
    Ok((result, tail))
}

fn validate_weights(weights: impl Iterator<Item = u16>) -> Result<(), Error> {
    let mut remaining = 10_000_u16;
    for weight in weights {
        if weight == 0 || weight > remaining {
            return Err(Error::InvalidWeights);
        }
        remaining -= weight;
    }
    if remaining != 0 {
        return Err(Error::InvalidWeights);
    }
    Ok(())
}

/// Сравнение при нулевой исходной позиции в инструменте. Сумма весов равна 10 000.
pub fn compare(t: Trade, scenarios: &[Scenario]) -> Result<Variants<Assessment>, Error> {
    validate_weights(scenarios.iter().map(|s| s.weight_bps))?;
    let mut basket = Vec::with_capacity(scenarios.len());
    let mut longs = Vec::with_capacity(scenarios.len());
    let mut shorts = Vec::with_capacity(scenarios.len());
    for s in scenarios {
        let (b, l, r) = reprice(t, s.shock)?;
        basket.push((b, s.weight_bps));
        longs.push((l, s.weight_bps));
        shorts.push((r, s.weight_bps));
    }

    let (portfolio, base_tail) = stats(basket.clone())?;
    let side = |positions: Vec<(i128, u16)>| -> Result<Assessment, Error> {
        // Складываем по исходам до сортировки. У пяти распределений разные хвосты.
        let joint = basket
            .iter()
            .zip(&positions)
            .map(|(&(b, w), &(p, _))| (b + p, w));
        let (portfolio, tail) = stats(joint.collect())?;
        let change = tail.checked_sub(base_tail).ok_or(Error::Overflow)?;
        Ok(Assessment {
            trade: Some(stats(positions)?.0),
            portfolio,
            delta_es95: money(change, TAIL_SCALE)?,
        })
    };
    Ok(Variants {
        hold: Assessment {
            trade: None,
            portfolio,
            delta_es95: 0,
        },
        long: side(longs)?,
        short: side(shorts)?,
    })
}

const EXAMPLE: Trade = Trade {
    notional: 100_000,
    long_cost: 100,
    short_cost: 300,
};
const DIVERGENCE: Shock = Shock {
    return_bps: 1_200,
    basket_pnl: -16_000,
};

fn scenario(weight_bps: u16, return_bps: i32, basket_pnl: i64) -> Scenario {
    Scenario {
        weight_bps,
        shock: Shock {
            return_bps,
            basket_pnl,
        },
    }
}

fn example() -> [Scenario; 7] {
    [
        scenario(200, -1100, -22_000),
        scenario(300, -600, -12_000),
        scenario(3000, -100, -2_000),
        scenario(2000, 0, 0),
        scenario(4000, 200, 4_000),
        scenario(300, 1000, 20_000),
        scenario(200, 1500, 30_000),
    ]
}

/// Воспроизводимый пример на условных данных.
pub fn demo() -> String {
    let cases = compare(EXAMPLE, &example()).expect("корректный контрольный набор");
    let shock = stress(EXAMPLE, DIVERGENCE).expect("корректный контрольный стресс");
    let line = |side: Assessment, cost: i64| {
        let s = side
            .trade
            .expect("для новой позиции рассчитана статистика сделки");
        format!(
            "расходы {cost}, средний результат сделки {:+}, вероятность убытка сделки {},{:02}%, ES95 сделки {}, ES95 портфеля {}, ΔES95 {:+}",
            s.expected_pnl, s.loss_bps / 100, s.loss_bps % 100, s.es95, side.portfolio.es95, side.delta_es95
        )
    };
    format!(
        "Условные данные на 5 дней, суммы в рублях. Номинал {}.\n\
         ES95 портфеля без сделки равен {}.\nЛонг — {}.\nШорт — {}.\n\
         Стресс без вероятности (корзина −8%, акция +12%). Результат портфеля без сделки {}, с лонгом {}, с шортом {}.",
        EXAMPLE.notional, cases.hold.portfolio.es95, line(cases.long, EXAMPLE.long_cost),
        line(cases.short, EXAMPLE.short_cost), shock.hold, shock.long, shock.short
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    const FREE: Trade = Trade {
        notional: 10_000,
        long_cost: 0,
        short_cost: 0,
    };

    #[test]
    fn seven_joint_outcomes() {
        let x = compare(EXAMPLE, &example()).unwrap();
        assert_eq!(x.hold.trade, None);
        assert_eq!(
            x.hold.portfolio,
            Stats {
                expected_pnl: 1400,
                loss_bps: 3500,
                es95: 16000
            }
        );
        assert_eq!(
            x.long.trade,
            Some(Stats {
                expected_pnl: 600,
                loss_bps: 5500,
                es95: 8100
            })
        );
        assert_eq!(
            x.short.trade,
            Some(Stats {
                expected_pnl: -1000,
                loss_bps: 6500,
                es95: 12300
            })
        );
        assert_eq!((x.long.portfolio.es95, x.long.delta_es95), (24100, 8100));
        assert_eq!((x.short.portfolio.es95, x.short.delta_es95), (8300, -7700));
        let mut reversed = example();
        reversed.reverse();
        assert_eq!(compare(EXAMPLE, &reversed), Ok(x));
    }

    #[test]
    fn stress_has_no_weight() {
        assert_eq!(
            stress(EXAMPLE, DIVERGENCE),
            Ok(Variants {
                hold: -16000,
                long: -4100,
                short: -28300
            })
        );
    }

    #[test]
    fn partial_tail_and_negative_es() {
        let rows = [scenario(9800, -10, 0), scenario(200, -1000, -100)];
        let x = compare(FREE, &rows).unwrap();
        assert_eq!(x.long.trade.unwrap().es95, 406);
        assert_eq!(x.long.portfolio.es95, 446);
        assert_eq!(x.short.trade.unwrap().es95, -10);
    }

    #[test]
    fn loss_and_delta_precede_rounding() {
        let x = compare(FREE, &[scenario(200, -1, -1), scenario(9800, 0, 0)]).unwrap();
        assert_eq!(x.long.trade.unwrap().loss_bps, 200);
        assert_eq!(
            (
                x.hold.portfolio.es95,
                x.long.portfolio.es95,
                x.long.delta_es95
            ),
            (0, 1, 0)
        );
        let tiny = Trade {
            notional: 1,
            ..FREE
        };
        let row = scenario(10000, -1, 0);
        assert_eq!(
            compare(tiny, &[row]).unwrap().long.trade.unwrap().loss_bps,
            10000
        );
        assert_eq!(
            stress(tiny, scenario(1, 5000, 0).shock),
            Ok(Variants {
                hold: 0,
                long: 1,
                short: -1
            })
        );
    }

    #[test]
    fn invalid_inputs() {
        let mut rows = example();
        assert_eq!(compare(FREE, &[]), Err(Error::InvalidWeights));
        for w in [0, 199, 201, u16::MAX] {
            rows[0].weight_bps = w;
            assert_eq!(compare(FREE, &rows), Err(Error::InvalidWeights));
        }
        for bad in [
            Trade {
                notional: 0,
                ..FREE
            },
            Trade {
                long_cost: -1,
                ..FREE
            },
            Trade {
                short_cost: -1,
                ..FREE
            },
        ] {
            assert_eq!(compare(bad, &example()), Err(Error::InvalidTrade));
            assert_eq!(stress(bad, DIVERGENCE), Err(Error::InvalidTrade));
        }
        assert_eq!(
            compare(FREE, &[scenario(10000, -10001, 0)]),
            Err(Error::InvalidReturn)
        );
    }

    #[test]
    fn overflow_is_reported() {
        let large = Trade {
            notional: i64::MAX,
            ..FREE
        };
        let row = scenario(10000, i32::MAX, i64::MIN);
        assert_eq!(stress(large, row.shock), Err(Error::Overflow));
        assert_eq!(compare(large, &[row]), Err(Error::Overflow));
        let row = scenario(10000, 1, i64::MAX);
        assert_eq!(stress(FREE, row.shock), Err(Error::Overflow));
        assert_eq!(compare(FREE, &[row]), Err(Error::Overflow));
        assert_eq!(
            compare(FREE, &[scenario(10000, 0, i64::MIN)]),
            Err(Error::Overflow)
        );
    }
}
