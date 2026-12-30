//! Граница WebView. Копейки идут десятичными строками без потерь в JS.
use super::{Card, Result, Settings};
use crate::{
    portfolio::{Balance, Portfolio, Position, PPM},
    risk::paths::{self, Evaluation, Mark, Plan, Point, Stress},
    training::Sample,
};
use serde_json::{json, Value};

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            initial: 1,
            units: 10,
            cash: "1000000".into(),
            buy: "10".into(),
            sell: "20".into(),
            slip_buy: "5".into(),
            slip_sell: "10".into(),
            borrow: "20".into(),
            max_lots: Some(5),
            collateral: Some("500000".into()),
            margin_bps: Some(5000),
            available: Some(true),
            stress_price: "8500".into(),
        }
    }
}

fn minor(s: &str) -> Result<i64> {
    s.parse::<i64>()
        .map_err(|_| "Проверьте сумму в копейках".into())
}

fn cost(s: &str) -> Result<i64> {
    let n = minor(s)?;
    if n < 0 {
        return Err("Расходы и обеспечение должны быть неотрицательными".into());
    }
    Ok(n)
}

fn variant(side: &str, e: Evaluation, stress: Stress) -> Value {
    let t = &e.transition;
    let fees = i128::from(t.fee_minor) + i128::from(t.slippage_minor) + i128::from(t.borrow_minor);
    let status = |s: paths::Status| format!("{s:?}");
    json!({
        "side": side, "target": t.target_lots, "delta": t.delta_lots,
        "expected": e.stats.expected_pnl.to_string(), "lossBps": e.stats.loss_bps,
        "es": e.stats.es95.to_string(), "change": e.delta_es95.to_string(),
        "required": e.limits.required_minor.map(|n| n.to_string()),
        "status": status(e.limits.status()), "volume": status(e.limits.volume),
        "loan": status(e.limits.borrow), "margin": status(e.limits.collateral),
        "fee": t.fee_minor.to_string(), "slip": t.slippage_minor.to_string(),
        "borrow": t.borrow_minor.to_string(), "cost": fees.to_string(),
        "stress": stress.outcome.pnl.to_string(), "stressStatus": status(stress.limits.status()),
        "results": e.outcomes.iter().map(|o|o.pnl.to_string()).collect::<Vec<_>>(),
    })
}

const INVALID: &str = "Проверьте суммы, размер лота и объём позиции";

impl Card {
    pub(super) fn evaluate(&mut self, sample: &Sample) -> Result<()> {
        let s = &self.settings;
        if !(1..=1_000_000).contains(&self.lots)
            || !(1..=1_000_000).contains(&s.units)
            || s.initial.unsigned_abs() > 1_000_000
            || s.max_lots.is_some_and(|n| n > 1_000_000)
            || s.margin_bps.is_some_and(|n| n > 10_000)
        {
            return Err("Проверьте число лотов, размер лота и ставку обеспечения".into());
        }
        let m = &sample.market;
        let batch = m["batch"].as_i64().ok_or("Нет среза")?;
        let decision = sample.db.decision_at(batch)?;
        let last = m["bars"]
            .as_array()
            .and_then(|bars| bars.last())
            .ok_or("Нет цены контакта")?;
        if decision != m["decision"] || decision != last["end"] || sample.protocol.key != self.key {
            return Err("Срезы портфеля и рынка не совпадают".into());
        }
        // ₽ × 10⁶ → копейки. Исключить неявное усечение в учебной ведомости.
        let price = last["ohlc"][3]
            .as_i64()
            .filter(|n| n % 10_000 == 0)
            .ok_or("Требуется цена в целых копейках")?
            / 10_000;
        let portfolio = Portfolio {
            schema: 1,
            revision: self.revision.parse()?,
            observed_at: decision,
            available_at: decision,
            base: "RUB".into(),
            balances: vec![Balance {
                currency: "RUB".into(),
                cash_minor: minor(&s.cash)?,
                fx_ppm: Some(PPM),
                positions: vec![Position {
                    instrument: self.key.clone(),
                    lots: s.initial,
                    units_per_lot: s.units,
                    price_minor: Some(price),
                    buy_fee_per_lot_minor: cost(&s.buy)?,
                    sell_fee_per_lot_minor: cost(&s.sell)?,
                }],
            }],
        };
        let plan = Plan {
            instrument: self.key.clone(),
            batch: Some(batch),
            decision,
            due: m["due"].as_i64().ok_or("Нет срока прогноза")?,
            lots: self.lots,
            buy_slip_per_lot: cost(&s.slip_buy)?,
            sell_slip_per_lot: cost(&s.slip_sell)?,
            borrow_per_short_lot: cost(&s.borrow)?,
            max_lots: s.max_lots,
            borrow_available: s.available,
            margin_bps: s.margin_bps,
            collateral_minor: s.collateral.as_deref().map(cost).transpose()?,
            ..Default::default()
        };
        let stress_price = minor(&s.stress_price)?;
        if stress_price <= 0 {
            return Err("Цена в стресс-сценарии должна быть положительной".into());
        }
        let value = portfolio.value_at(decision).map_err(|_| INVALID)?;
        if !s.enabled {
            return Ok(());
        }
        self.value = Some(value.to_string());
        let cases = paths::history(&sample.db, &sample.protocol, batch, &portfolio)?;
        for c in &cases {
            let origin = c.origin.ok_or("Нет источника траектории")?;
            self.cases
                .push(json!({"batch":origin.fact_batch,"weight":c.weight_bps}));
        }
        let manual = paths::Path {
            decision,
            points: vec![Point {
                at: plan.due,
                marks: [(
                    self.key.clone(),
                    Mark {
                        price_minor: stress_price,
                        income_minor: 0,
                    },
                )]
                .into(),
                fx_ppm: Default::default(),
            }],
        };
        let risk = paths::compare(&portfolio, &plan, &cases).map_err(|_| INVALID)?;
        let stress = paths::stress(&portfolio, &plan, &manual).map_err(|_| INVALID)?;
        self.options = vec![
            variant("hold", risk.hold, stress.hold),
            variant("long", risk.long, stress.long),
            variant("short", risk.short, stress.short),
        ];
        if s.initial != 0 {
            self.options.push(variant(
                "close",
                paths::close(&portfolio, &plan, &cases).map_err(|_| INVALID)?,
                paths::stress_close(&portfolio, &plan, &manual).map_err(|_| INVALID)?,
            ));
        }
        Ok(())
    }
}
