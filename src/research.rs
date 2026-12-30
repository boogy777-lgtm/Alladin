//! REQ-15. Частоты и сравнения для заранее зарегистрированных H1 и H2.
//! Индексы трёх классов определяет Target::class, сроки — docs/H1-H2.md.
pub mod meta;
mod metrics;
use crate::{
    analysis::{Boundary, Reaction},
    archive::market::Window,
    episodes::{Attempt, Direction, Settings},
};
pub use metrics::{Bin, Score};
use serde::{Deserialize, Serialize};

pub const METHOD: &str = "support/1";
pub const HORIZON: usize = 12;

/// Границы полуоткрытых интервалов в секундах UTC.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Protocol {
    pub key: String,
    pub settings: Settings,
    pub calibration: i64,
    pub holdout: i64,
    pub end: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Target {
    Reaction,
    Direction,
    FirstBoundary,
}
const TARGETS: [Target; 3] = [Target::Reaction, Target::Direction, Target::FirstBoundary];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Model {
    Base,
    Trend,
    TrendZone,
}
const MODELS: [Model; 3] = [Model::Base, Model::Trend, Model::TrendZone];

/// Реестр для воспроизведения опубликованных опытов. Параметры зоны,
/// горизонт и границы выборок хранятся вместе с ним в Protocol.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Hypothesis {
    pub id: &'static str,
    pub baseline: &'static str,
    pub features: &'static str,
    pub targets: [Target; 3],
}

pub const REGISTRY: [Hypothesis; 2] = [
    Hypothesis {
        id: "H1",
        baseline: "Частоты при снижении к поддержке",
        features: "Сила снижения H1, возраст зоны и число предыдущих контактов",
        targets: TARGETS,
    },
    Hypothesis {
        id: "H2",
        baseline: "Победитель H1 по каждой цели на окне подбора",
        features: "Наличие сужающегося клина до касания поддержки",
        targets: TARGETS,
    },
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    pub batch: i64,
    pub known: i64,
    pub reaction: Reaction,
    pub direction: Direction,
    pub path: Boundary,
}

impl Target {
    fn class(self, f: &Fact) -> Option<usize> {
        match self {
            Self::Reaction => match f.reaction {
                Reaction::Bounce => Some(0),
                Reaction::Break => Some(1),
                Reaction::Timeout => Some(2),
                Reaction::Pending => None,
            },
            Self::Direction => match f.direction {
                Direction::Up => Some(0),
                Direction::Down => Some(1),
                Direction::Flat => Some(2),
                Direction::Pending | Direction::UndefinedBase => None,
            },
            Self::FirstBoundary => match f.path {
                Boundary::Upper => Some(0),
                Boundary::Lower => Some(1),
                Boundary::Timeout => Some(2),
                Boundary::Pending | Boundary::Ambiguous => None,
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Features {
    pub attempt: Attempt,
    pub previous_contacts: u64,
    /// Изменение EMA(1) за последний полный час в 10⁻¹² валюты.
    pub slope: i128,
    pub hour_end: i64,
}

impl Features {
    fn group(&self, model: Model) -> (bool, bool, bool) {
        let age = self.attempt.zone.age_at(self.attempt.contact.end);
        (
            model != Model::Base && self.slope <= -10_000_000,
            model == Model::TrendZone && age.is_some_and(|s| s >= 2 * 86400),
            model == Model::TrendZone && self.previous_contacts > 0,
        )
    }

    fn wedge(&self) -> bool {
        self.attempt.wedge.is_some()
    }
}

/// Сохраняем численности даже при отказе от численной оценки.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts(pub [usize; 3]);

impl Counts {
    pub fn probabilities(self) -> Option<[f64; 3]> {
        let n = self.0.into_iter().map(|x| x as u128).sum::<u128>();
        (n >= 6 && !self.0.contains(&0))
            .then(|| self.0.map(|x| (x as u128 + 1) as f64 / (n + 3) as f64))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forecast {
    pub target: Target,
    /// Порядок: Base, Trend, TrendZone. H2 фиксируется только на испытании.
    pub h1: [Counts; 3],
    pub h2: Option<(Model, Counts)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub batch: i64,
    pub decision: i64,
    pub calendar: i64,
    pub windows: [Window; HORIZON],
    pub features: Features,
    pub forecasts: [Forecast; 3],
    /// При чтении подставляется из отдельной таблицы по номеру среза.
    pub fact: Option<Fact>,
}

impl Record {
    pub fn due(&self) -> i64 {
        self.windows[HORIZON - 1].end
    }
}

impl Protocol {
    pub(crate) fn predict(&self, past: &[Record], x: &Features) -> [Forecast; 3] {
        let decision = x.attempt.contact.end;
        let before = self.calibration.min(decision);
        let mut predictions = TARGETS.map(|target| Forecast {
            target,
            h1: [Counts::default(); 3],
            h2: (decision >= self.holdout).then(|| {
                // После первого решения на испытании продолжаем с уже
                // зафиксированным победителем этой цели.
                let model = past
                    .last()
                    .and_then(|r| r.forecasts[target as usize].h2)
                    .map(|(model, _)| model)
                    .unwrap_or_else(|| {
                        compare(past, target, self.calibration, self.holdout, None).winner()
                    });
                (model, Counts::default())
            }),
        });
        for row in past {
            let Some(fact) = row
                .fact
                .as_ref()
                .filter(|f| f.known < before && row.due() < before)
            else {
                continue;
            };
            for forecast in &mut predictions {
                let Some(class) = forecast.target.class(fact) else {
                    continue;
                };
                for (i, model) in MODELS.into_iter().enumerate() {
                    if x.group(model) == row.features.group(model) {
                        forecast.h1[i].0[class] += 1;
                        if let Some((selected, counts)) = &mut forecast.h2 {
                            if *selected == model && x.wedge() == row.features.wedge() {
                                counts.0[class] += 1;
                            }
                        }
                    }
                }
            }
        }
        predictions
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub enum Verdict {
    Descriptive,
    Insufficient,
    Unconfirmed,
    Improved,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Comparison {
    pub total: usize,
    pub pending: usize,
    pub undefined: usize,
    pub abstained: usize,
    pub coverage: Option<f64>,
    pub batches: Vec<i64>,
    pub classes: Counts,
    /// Исходы на общей выборке без клина и с клином.
    pub by_wedge: [Counts; 2],
    /// H2 для первой границы. Доля верхних выходов с клином минус доля без клина.
    pub upper_share_change: Option<f64>,
    pub reference: Option<Score>,
    pub candidates: Vec<Candidate>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Candidate {
    pub model: Model,
    pub with_wedge: bool,
    pub score: Option<Score>,
    pub block_gain: Option<[f64; 2]>,
    pub verdict: Verdict,
}

impl Counts {
    fn sufficient(&self, coverage: Option<f64>) -> bool {
        self.0.iter().sum::<usize>() >= 20
            && self.0.iter().all(|n| *n >= 3)
            && coverage.is_some_and(|r| r >= 0.8)
    }
}

impl Comparison {
    fn sufficient(&self) -> bool {
        self.classes.sufficient(self.coverage)
    }

    fn winner(&self) -> Model {
        let Some(base) = &self.reference else {
            return Model::Base;
        };
        if !self.sufficient() {
            return Model::Base;
        }
        let mut best = (Model::Base, base.brier);
        for c in &self.candidates {
            if let Some(s) = &c.score {
                if s.brier < best.1 && base.brier - s.brier >= 0.01 {
                    best = (c.model, s.brier);
                }
            }
        }
        best.0
    }
}

/// В H1 все три модели получают общие строки. В H2 на общей выборке
/// остаются ровно две оценки — замороженный победитель и его вариант с клином.
fn compare(
    rows: &[Record],
    target: Target,
    start: i64,
    end: i64,
    winner: Option<Model>,
) -> Comparison {
    let mut result = Comparison::default();
    let mut reference = Vec::new();
    let mut variants = vec![Vec::new(); if winner.is_some() { 1 } else { 2 }];
    for row in rows.iter().filter(|r| (start..end).contains(&r.decision)) {
        result.total += 1;
        let Some(fact) = row
            .fact
            .as_ref()
            .filter(|f| f.known < end && row.due() < end)
        else {
            result.pending += 1;
            continue;
        };
        let Some(class) = target.class(fact) else {
            result.undefined += 1;
            continue;
        };
        let p = &row.forecasts[target as usize];
        let (base, candidates) = match winner {
            None => (p.h1[0], &p.h1[1..]),
            Some(m) => {
                let Some((model, counts)) = &p.h2 else {
                    continue;
                };
                if *model != m {
                    continue;
                }
                (p.h1[m as usize], std::slice::from_ref(counts))
            }
        };
        let Some(prob) = base.probabilities() else {
            continue;
        };
        if candidates.iter().any(|c| c.probabilities().is_none()) {
            continue;
        }
        reference.push((prob, class));
        for (v, c) in variants.iter_mut().zip(candidates) {
            v.push((c.probabilities().unwrap(), class));
        }
        result.batches.push(row.batch);
        result.classes.0[class] += 1;
        result.by_wedge[row.features.wedge() as usize].0[class] += 1;
    }
    let eligible = result.total - result.pending - result.undefined;
    result.abstained = eligible - reference.len();
    if eligible > 0 {
        result.coverage = Some(reference.len() as f64 / eligible as f64);
    }
    result.reference = metrics::score(&reference);
    let primary = winner.is_some() && target == Target::FirstBoundary;
    if primary {
        let [plain, wedge] = result.by_wedge.map(|Counts(ns)| {
            let n = ns.iter().sum::<usize>();
            if n == 0 {
                None
            } else {
                Some(ns[0] as f64 / n as f64)
            }
        });
        result.upper_share_change = wedge.zip(plain).map(|(w, p)| w - p);
    }
    for (i, v) in variants.into_iter().enumerate() {
        let pairs = reference
            .iter()
            .zip(&v)
            .map(|(&(a, y), &(b, _))| (a, b, y))
            .collect::<Vec<_>>();
        let block_gain = metrics::block_interval(&pairs);
        let score = metrics::score(&v);
        let mut verdict = Verdict::Insufficient;
        if let (Some(a), Some(b), Some([low, _])) = (&result.reference, &score, block_gain) {
            if result.sufficient() && (!primary || result.upper_share_change.is_some()) {
                verdict = if a.brier - b.brier >= 0.01
                    && low > 0.
                    && b.calibration_error <= 0.10
                    && result.upper_share_change.is_none_or(|delta| delta > 0.)
                {
                    Verdict::Improved
                } else {
                    Verdict::Unconfirmed
                };
            }
        }
        result.candidates.push(Candidate {
            model: winner.unwrap_or(MODELS[i + 1]),
            with_wedge: winner.is_some(),
            score,
            block_gain,
            verdict,
        });
    }
    result
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Evaluation {
    pub target: Target,
    pub training_classes: Counts,
    pub calibration: Comparison,
    pub selected: Option<Model>,
    pub h1: Comparison,
    pub h2: Comparison,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    pub method: &'static str,
    pub hypotheses: [Hypothesis; 2],
    pub calibration: i64,
    pub holdout: i64,
    pub end: i64,
    pub key: String,
    pub batch: i64,
    pub decision: i64,
    pub training_contacts: usize,
    pub training: usize,
    pub complete: bool,
    pub targets: [Evaluation; 3],
}

impl Protocol {
    pub(crate) fn report(&self, batch: i64, decision: i64, records: &[Record]) -> Report {
        let complete = decision >= self.end;
        let mut training = 0;
        let mut classes = [Counts::default(); 3];
        let mut training_contacts = 0;
        for row in records.iter().take_while(|r| r.decision < self.calibration) {
            training_contacts += 1;
            if let Some(f) = row
                .fact
                .as_ref()
                .filter(|f| f.known < self.calibration && row.due() < self.calibration)
            {
                training += 1;
                for t in TARGETS {
                    if let Some(class) = t.class(f) {
                        classes[t as usize].0[class] += 1;
                    }
                }
            }
        }
        Report {
            method: METHOD,
            hypotheses: REGISTRY,
            calibration: self.calibration,
            holdout: self.holdout,
            end: self.end,
            key: self.key.clone(),
            batch,
            decision,
            training_contacts,
            training,
            complete,
            targets: TARGETS.map(|target| {
                let mut evaluation = Evaluation {
                    target,
                    training_classes: classes[target as usize],
                    calibration: Comparison::default(),
                    selected: None,
                    h1: Comparison::default(),
                    h2: Comparison::default(),
                };
                // До закрытия окна не выдаём промежуточный выбор или
                // промежуточную оценку испытания за окончательный результат.
                if decision >= self.holdout {
                    evaluation.calibration =
                        compare(records, target, self.calibration, self.holdout, None);
                    let winner = evaluation.calibration.winner();
                    evaluation.selected = Some(winner);
                    if complete {
                        evaluation.h1 = compare(records, target, self.holdout, self.end, None);
                        for c in &mut evaluation.h1.candidates {
                            if c.model != winner {
                                c.verdict = Verdict::Descriptive;
                            }
                        }
                        evaluation.h2 =
                            compare(records, target, self.holdout, self.end, Some(winner));
                    }
                }
                evaluation
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probabilities_require_each_class_and_six_cases() {
        assert_eq!(Counts([1, 2, 2]).probabilities(), None);
        assert_eq!(Counts([30, 10, 0]).probabilities(), None);
        assert_eq!(
            Counts([1, 2, 3]).probabilities(),
            Some([2. / 9., 3. / 9., 4. / 9.])
        );
        assert_eq!(Counts([usize::MAX; 3]).probabilities(), Some([1. / 3.; 3]));
    }

    #[test]
    fn selection_requires_coverage_all_classes_and_a_material_gain() {
        let baseline = metrics::score(&[([0.5, 0.25, 0.25], 0); 20]).unwrap();
        let candidate = Candidate {
            model: Model::Trend,
            with_wedge: false,
            score: metrics::score(&[([0.8, 0.1, 0.1], 0); 20]),
            block_gain: None,
            verdict: Verdict::Unconfirmed,
        };
        let mut comparison = Comparison {
            batches: (0..20).collect(),
            coverage: Some(0.8),
            classes: Counts([10, 7, 3]),
            reference: Some(baseline.clone()),
            candidates: vec![
                candidate.clone(),
                Candidate {
                    model: Model::TrendZone,
                    ..candidate
                },
            ],
            ..Comparison::default()
        };
        assert_eq!(comparison.winner(), Model::Trend);
        comparison.coverage = Some(0.79);
        assert_eq!(comparison.winner(), Model::Base);
        comparison.coverage = Some(1.);
        comparison.classes = Counts([10, 8, 2]);
        assert_eq!(comparison.winner(), Model::Base);
        comparison.classes = Counts([10, 7, 3]);
        for candidate in &mut comparison.candidates {
            candidate.score.as_mut().unwrap().brier = baseline.brier - 0.009;
        }
        assert_eq!(comparison.winner(), Model::Base);
    }
}
