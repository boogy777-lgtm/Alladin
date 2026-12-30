//! R02/1. Движущаяся полоса одного ряда. Цены входа и допуск в 10⁻⁶,
//! разности и уровни выхода в 10⁻¹² единицы валюты. Время в секундах UTC.
use crate::{analysis::Ema, frames::Closed};
use serde::{Deserialize, Serialize};

pub const METHOD: &str = "R02/1";
const SCALE: i128 = 1_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Side {
    Above,
    Below,
}

/// Наблюдение доступно с момента получения всех входов очередного закрытия.
/// Пробой и отскок определяются отдельно по замороженной при контакте зоне.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Interaction {
    /// EMA перед обработкой свечи. По ней определены обе границы полосы.
    pub reference: i128,
    /// Изменение EMA за свечу и отклонение закрытия от reference.
    pub slope: i128,
    pub distance: i128,
    /// При касании — сторона, с которой предыдущая свеча целиком вышла из полосы.
    pub approach: Option<Side>,
    pub touched: bool,
    /// В момент подхода цена прошла за противоположный край полосы.
    pub pierced: bool,
    /// Число закрытий подряд внутри полосы и сдвиг её оси за эту серию.
    pub inside: u64,
    pub shift: i128,
}

impl Interaction {
    /// Для опыта R02/1 нужны три закрытия подряд и сдвиг хотя бы на одну
    /// единицу входной цены. Стояние у неподвижной EMA учитывается отдельно.
    pub fn sliding(&self) -> bool {
        self.inside >= 3 && self.shift.unsigned_abs() >= SCALE as u128
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Band {
    period: u32,
    tolerance: i64,
    ema: Ema,
    last: Option<Closed>,
    outside: Option<Side>,
    interaction: Option<Interaction>,
}

impl Band {
    pub fn new(period: u32, tolerance: i64) -> Result<Self, String> {
        if period == 0 || tolerance < 0 {
            return Err("invalid EMA band settings".into());
        }
        Ok(Self {
            period,
            tolerance,
            ema: Ema::default(),
            last: None,
            outside: None,
            interaction: None,
        })
    }

    pub fn period(&self) -> u32 {
        self.period
    }
    pub fn count(&self) -> u64 {
        self.ema.count()
    }
    pub fn known(&self) -> Option<i64> {
        self.last.map(|c| c.known)
    }
    pub fn value(&self) -> Option<i128> {
        self.ema.value()
    }

    /// На N-й свече готова EMA(N). Первое наблюдение доступно на N+1.
    pub fn interaction(&self) -> Option<&Interaction> {
        self.interaction.as_ref()
    }

    /// Изменение ширины между двумя EMA одного ряда и интервала.
    /// Положительное число означает сжатие. Сравниваются синхронные срезы.
    pub fn compression(&self, other: &Self) -> Option<i128> {
        if self.last != other.last || self.count() != other.count() || self.period == other.period {
            return None;
        }
        let before = self.interaction()?.reference - other.interaction()?.reference;
        let after = self.value()? - other.value()?;
        Some(before.abs() - after.abs())
    }

    /// Вызывающий код проверяет непрерывность и выбирает закрытые свечи
    /// одного ряда на срезе. Задержка прошлого входа учитывается до конца ряда.
    pub fn push(&mut self, candle: Closed) -> Result<(), String> {
        let candle = candle.after(self.last)?;
        let bar = candle.bar;
        let reference = self.value();
        self.ema.push(self.period, bar.close)?;
        self.last = Some(candle);
        if let (Some(reference), Some(now)) = (reference, self.value()) {
            let delta = |price: i64| i128::from(price) * SCALE - reference;
            let (low, high, distance) = (delta(bar.low), delta(bar.high), delta(bar.close));
            let width = i128::from(self.tolerance) * SCALE;
            let touched = low <= width && high >= -width;
            let approach = self.outside.filter(|_| touched);
            let pierced = match approach {
                Some(Side::Above) => low < -width,
                Some(Side::Below) => high > width,
                None => false,
            };
            self.outside = if low > width {
                Some(Side::Above)
            } else if high < -width {
                Some(Side::Below)
            } else {
                None
            };
            let (inside, shift) = if distance.abs() > width {
                (0, 0)
            } else if let Some(prev) = self.interaction().filter(|v| v.inside > 0) {
                (prev.inside + 1, prev.shift + reference - prev.reference)
            } else {
                (1, 0)
            };
            self.interaction = Some(Interaction {
                reference,
                slope: now - reference,
                distance,
                approach,
                touched,
                pierced,
                inside,
                shift,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::Bar;

    fn point(ts: i64, price: i64) -> Closed {
        Closed {
            bar: Bar {
                ts,
                open: price,
                low: price,
                high: price,
                close: price,
            },
            end: ts + 1,
            known: ts + 1,
        }
    }

    #[test]
    fn approach_uses_the_previous_ema_and_requires_a_touch() {
        for (sign, side) in [(1, Side::Above), (-1, Side::Below)] {
            let mut band = Band::new(3, 1).unwrap();
            for (i, p) in [100, 100, 100].into_iter().enumerate() {
                band.push(point(i as i64, sign * p)).unwrap();
                assert_eq!(band.interaction(), None);
            }
            band.push(point(3, sign * 110)).unwrap();
            assert!(!band.interaction().unwrap().touched);
            let mut gap = band.clone();
            gap.push(point(4, sign * 98)).unwrap();
            assert_eq!(gap.interaction().unwrap().approach, None);
            let mut contact = point(4, sign * 106);
            if sign > 0 {
                contact.bar.low = 103;
            } else {
                contact.bar.high = -103;
            }
            band.push(contact).unwrap();
            let x = band.interaction().unwrap();
            assert_eq!(x.approach, Some(side));
            assert!(x.touched && x.pierced);
            assert_eq!(x.reference, i128::from(sign) * 105 * SCALE);
            assert_eq!(x.slope, i128::from(sign) * SCALE / 2);
            assert_eq!(x.distance, i128::from(sign) * SCALE);
            assert_eq!(x.inside, 1);
        }
    }

    #[test]
    fn slide_survives_restart_and_a_late_bar_cannot_advance_availability() {
        let mut band = Band::new(1, 1).unwrap();
        let mut delayed = point(0, 100);
        delayed.known = 20;
        band.push(delayed).unwrap();
        band.push(point(1, 101)).unwrap();
        let mut resumed: Band =
            serde_json::from_slice(&serde_json::to_vec(&band).unwrap()).unwrap();
        for b in [&mut band, &mut resumed] {
            b.push(point(2, 102)).unwrap();
            assert!(!b.interaction().unwrap().sliding());
            b.push(point(3, 103)).unwrap();
            assert!(b.interaction().unwrap().sliding());
            assert_eq!(b.interaction().unwrap().shift, 2 * SCALE);
            assert_eq!(b.known(), Some(20));
            b.push(point(4, 105)).unwrap();
            assert_eq!(b.interaction().unwrap().inside, 0);
        }
        assert_eq!(band, resumed);
        assert!(band.push(point(4, 106)).is_err());
        assert_eq!(band, resumed);
        assert!(Band::new(0, 1).is_err());
        assert!(Band::new(1, -1).is_err());
    }

    #[test]
    fn replay_from_before_a_correction_preserves_the_original_cut() {
        let run = |mut band: Band, candles: &[Closed]| {
            for &c in candles {
                band.push(c).unwrap();
            }
            band
        };
        let mut history: Vec<_> = (0..10).map(|t| point(t, 100 + t)).collect();
        let initial = Band::new(3, 2).unwrap();
        let prefix = run(initial.clone(), &history[..5]);
        let old = run(prefix.clone(), &history[5..]);
        assert!(old.interaction().unwrap().sliding());
        let published = serde_json::to_vec(&old).unwrap();
        history[5] = point(5, 125);
        history[5].known = 20;
        let corrected = run(prefix, &history[5..]);
        assert_eq!(corrected, run(initial, &history));
        assert_eq!(corrected.known(), Some(20));
        assert_ne!(old.value(), corrected.value());
        assert_eq!(published, serde_json::to_vec(&old).unwrap());
    }

    #[test]
    fn compare_warmed_periods_on_the_same_close() {
        let mut fast = Band::new(1, 0).unwrap();
        let mut slow = Band::new(3, 0).unwrap();
        for (t, p) in [100, 100, 100, 110, 105].into_iter().enumerate() {
            let c = point(t as i64, p);
            fast.push(c).unwrap();
            assert_eq!(fast.compression(&slow), None);
            slow.push(c).unwrap();
            let expected = match t {
                3 => Some(-5 * SCALE),
                4 => Some(5 * SCALE),
                _ => None,
            };
            assert_eq!(fast.compression(&slow), expected);
        }
    }
}
