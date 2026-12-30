//! Срез ручного портфеля и расчёт перехода по неизменным ценам.
//! Суммы заданы в младших единицах своей валюты, время — в секундах Unix UTC.
//! Версия среза охватывает остатки, цены, курсы и тарифы вместе.

use serde::Deserialize;
use std::collections::BTreeSet;

pub(crate) const PPM: i64 = 1_000_000;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Portfolio {
    pub schema: u32,
    pub revision: u64,
    pub observed_at: i64,
    pub available_at: i64,
    pub base: String,
    pub balances: Vec<Balance>,
}

/// Позиции, цены и расходы относятся к валюте данного остатка.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Balance {
    pub currency: String,
    pub cash_minor: i64,
    /// За 1 млн младших единиц валюты, в младших единицах базовой.
    pub fx_ppm: Option<i64>,
    pub positions: Vec<Position>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Position {
    /// Уникальный ключ во всём портфеле, включая площадку.
    pub instrument: String,
    /// Ноль задаётся явно для расчёта открытия позиции.
    pub lots: i64,
    pub units_per_lot: u32,
    pub price_minor: Option<i64>,
    pub buy_fee_per_lot_minor: i64,
    pub sell_fee_per_lot_minor: i64,
}

/// Модель перехода, без изменения исходного среза и без проверки допуска.
/// Денежные поля без префикса base относятся к валюте инструмента.
#[derive(Debug, PartialEq, Eq)]
pub struct Preview {
    pub base_before_minor: i64,
    pub base_after_minor: i64,
    pub currency: String,
    pub delta_lots: i64,
    pub delta_units: i64,
    pub turnover_minor: i64,
    pub fee_minor: i64,
    pub after: Portfolio,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    InvalidSnapshot,
    NotYetAvailable,
    InvalidCurrency(String),
    MissingRate(String),
    InvalidPosition(String),
    MissingPrice(String),
    UnknownInstrument(String),
    Overflow,
}

impl Position {
    fn price(&self) -> Result<i64, Error> {
        match self.price_minor {
            None => Err(Error::MissingPrice(self.instrument.clone())),
            Some(p) if p > 0 => Ok(p),
            _ => Err(Error::InvalidPosition(self.instrument.clone())),
        }
    }

    pub(crate) fn units(&self, lots: i64) -> Result<i64, Error> {
        lots.checked_mul(i64::from(self.units_per_lot))
            .ok_or(Error::Overflow)
    }

    pub fn value_minor(&self) -> Result<i64, Error> {
        if self.units_per_lot == 0
            || self.buy_fee_per_lot_minor < 0
            || self.sell_fee_per_lot_minor < 0
        {
            return Err(Error::InvalidPosition(self.instrument.clone()));
        }
        self.units(self.lots)?
            .checked_mul(self.price()?)
            .ok_or(Error::Overflow)
    }
}

impl Portfolio {
    /// Остаток и позиции одной валюты складываются до перевода в базовую.
    /// Округление один раз для всего портфеля, ровно половина — от нуля.
    pub fn value_at(&self, at: i64) -> Result<i64, Error> {
        let total = self.value_ppm_at(at)?;
        let scale = i128::from(PPM);
        let rounded = total
            .checked_add(total.signum() * (scale / 2))
            .ok_or(Error::Overflow)?
            / scale;
        i64::try_from(rounded).map_err(|_| Error::Overflow)
    }

    /// Разность между двумя оценками берут до округления валютных остатков.
    pub(crate) fn value_ppm_at(&self, at: i64) -> Result<i128, Error> {
        if self.schema != 1
            || self.revision == 0
            || self.observed_at < 0
            || self.available_at < self.observed_at
        {
            return Err(Error::InvalidSnapshot);
        }
        if self.available_at > at {
            return Err(Error::NotYetAvailable);
        }
        let mut currencies = BTreeSet::new();
        let mut instruments = BTreeSet::new();
        let mut total = 0_i128;
        for balance in &self.balances {
            let code = &balance.currency;
            let rate = balance
                .fx_ppm
                .ok_or_else(|| Error::MissingRate(code.clone()))?;
            if code.len() != 3
                || !code.bytes().all(|c| c.is_ascii_uppercase())
                || !currencies.insert(code)
                || rate <= 0
                || (code == &self.base && rate != PPM)
            {
                return Err(Error::InvalidCurrency(code.clone()));
            }
            let mut net = i128::from(balance.cash_minor);
            for position in &balance.positions {
                let key = &position.instrument;
                if key.is_empty()
                    || key.chars().any(|c| c.is_whitespace() || c.is_control())
                    || !instruments.insert(key)
                {
                    return Err(Error::InvalidPosition(key.clone()));
                }
                net += i128::from(position.value_minor()?);
            }
            let amount = net.checked_mul(i128::from(rate)).ok_or(Error::Overflow)?;
            total = total.checked_add(amount).ok_or(Error::Overflow)?;
        }
        if !currencies.contains(&self.base) {
            return Err(Error::InvalidCurrency(self.base.clone()));
        }
        Ok(total)
    }

    /// Положительное изменение означает покупку, отрицательное — продажу.
    /// Расходы перехода зависят от объёма сделки, включая обе части разворота.
    pub fn preview_at(
        &self,
        at: i64,
        instrument: &str,
        target_lots: i64,
    ) -> Result<Preview, Error> {
        let base_before_minor = self.value_at(at)?;
        let mut after = self.clone();
        for balance in &mut after.balances {
            let Some(p) = balance
                .positions
                .iter_mut()
                .find(|p| p.instrument == instrument)
            else {
                continue;
            };
            let delta_lots = target_lots.checked_sub(p.lots).ok_or(Error::Overflow)?;
            let delta_units = p.units(delta_lots)?;
            let gross = delta_units.checked_mul(p.price()?).ok_or(Error::Overflow)?;
            let per_lot = if delta_lots < 0 {
                p.sell_fee_per_lot_minor
            } else {
                p.buy_fee_per_lot_minor
            };
            let fee_minor = delta_lots
                .checked_abs()
                .and_then(|n| n.checked_mul(per_lot))
                .ok_or(Error::Overflow)?;
            balance.cash_minor = i64::try_from(
                i128::from(balance.cash_minor) - i128::from(gross) - i128::from(fee_minor),
            )
            .map_err(|_| Error::Overflow)?;
            p.lots = target_lots;
            let currency = balance.currency.clone();
            return Ok(Preview {
                currency,
                base_before_minor,
                base_after_minor: after.value_at(at)?,
                delta_lots,
                delta_units,
                turnover_minor: gross.checked_abs().ok_or(Error::Overflow)?,
                fee_minor,
                after,
            });
        }
        Err(Error::UnknownInstrument(instrument.to_owned()))
    }
}
