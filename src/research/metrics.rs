//! Вероятностные оценки на одних и тех же завершённых эпизодах.
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Bin {
    pub n: usize,
    pub mean: f64,
    pub frequency: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Score {
    pub n: usize,
    pub brier: f64,
    pub log_loss: f64,
    pub calibration_error: f64,
    /// Класс × диапазон с шагом 0,2. Единица входит в последний диапазон.
    pub bins: [[Option<Bin>; 5]; 3],
}

pub(super) fn brier(p: [f64; 3], actual: usize) -> f64 {
    p.into_iter()
        .enumerate()
        .map(|(class, value)| (value - f64::from(class == actual)).powi(2))
        .sum()
}

pub(super) fn score(rows: &[([f64; 3], usize)]) -> Option<Score> {
    let n = rows.len();
    if n == 0 {
        return None;
    }
    let mut totals = [[(0usize, 0.0, 0usize); 5]; 3];
    let (mut squares, mut loss) = (0.0, 0.0);
    for &(p, actual) in rows {
        // Лапласовское сглаживание даёт строго положительную вероятность факта.
        squares += brier(p, actual);
        loss -= p[actual].ln();
        for (class, value) in p.into_iter().enumerate() {
            let bin = &mut totals[class][((value * 5.0) as usize).min(4)];
            bin.0 += 1;
            bin.1 += value;
            bin.2 += usize::from(class == actual);
        }
    }
    let mut error = 0.0;
    let bins = totals.map(|class| {
        class.map(|(count, sum, hits)| {
            error += (sum - hits as f64).abs();
            if count == 0 {
                return None;
            }
            Some(Bin {
                n: count,
                mean: sum / count as f64,
                frequency: hits as f64 / count as f64,
            })
        })
    });
    Some(Score {
        n,
        brier: squares / n as f64,
        log_loss: loss / n as f64,
        calibration_error: error / (3.0 * n as f64),
        bins,
    })
}

/// Разброс средних выигрышей кандидата по хронологическим блокам.
/// Остаток входит в последний полный блок. Для сравнения нужны два блока.
pub(super) fn block_interval(pairs: &[([f64; 3], [f64; 3], usize)]) -> Option<[f64; 2]> {
    const SIZE: usize = 5;
    let blocks = pairs.len() / SIZE;
    if blocks < 2 {
        return None;
    }
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    for block in 0..blocks {
        let start = SIZE * block;
        let end = if block + 1 == blocks {
            pairs.len()
        } else {
            start + SIZE
        };
        let gain = pairs[start..end]
            .iter()
            .map(|&(base, candidate, actual)| brier(base, actual) - brier(candidate, actual))
            .sum::<f64>()
            / (end - start) as f64;
        low = low.min(gain);
        high = high.max(gain);
    }
    Some([low, high])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hand_checked_three_class_losses_and_bins() {
        assert!(score(&[]).is_none());
        let s = score(&[([0.25, 0.5, 0.25], 0), ([0.5, 0.25, 0.25], 0)]).unwrap();
        assert_eq!(s.n, 2);
        assert_eq!(s.brier, 0.625);
        assert!((s.log_loss - 8.0_f64.ln() / 2.0).abs() < 1e-14);
        assert_eq!(s.calibration_error, 1.25 / 3.0);
        assert_eq!(
            s.bins[2][1],
            Some(Bin {
                n: 2,
                mean: 0.25,
                frequency: 0.0
            })
        );
        assert_eq!(s.bins[2][2], None);
    }

    #[test]
    fn calibration_counts_hits_within_each_bin_before_taking_absolute_error() {
        let s = score(&[([0.5, 0.5, 0.0], 0), ([0.5, 0.5, 0.0], 1)]).unwrap();
        assert_eq!(s.calibration_error, 0.0);
        let edge = score(&[([0.2, 0.8, 0.0], 1), ([0.0, 1.0, 0.0], 1)]).unwrap();
        assert_eq!(edge.bins[0][1].unwrap().mean, 0.2);
        assert_eq!(edge.bins[1][4].unwrap().n, 2);
    }

    #[test]
    fn chronological_tail_is_part_of_last_block() {
        let a = [1.0, 0.0, 0.0];
        let b = [0.5, 0.5, 0.0];
        let mut pairs = [(a, b, 0); 12];
        pairs[5..10].fill((a, a, 0));
        pairs[10..].fill((b, a, 0));
        assert_eq!(block_interval(&pairs[..9]), None);
        assert_eq!(block_interval(&pairs[..10]), Some([-0.5, 0.0]));
        assert_eq!(block_interval(&pairs), Some([-0.5, 1.0 / 7.0]));
    }
}
