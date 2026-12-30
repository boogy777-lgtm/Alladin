//! meta/1. Решение сохраняют один раз. Факт присоединяют по срезу support/1.
//! Все расчёты одной оценки относятся к одной цели на горизонте support/1.
use super::{metrics, Counts, Fact, Protocol, Record, Score, Target, TARGETS};
use crate::context::Snapshot;
use serde::{Deserialize, Serialize};
use std::ops::Range;

pub const METHOD: &str = "meta/1";
type Prob = [f64; 3];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub hour_end: i64,
    pub hour_slope: i128,
    pub previous_contacts: u64,
    pub wedge: bool,
    pub ema_touch: Option<bool>,
    pub external_falling: Option<bool>,
    pub negative_surprise: Option<bool>,
    /// Срез context/2 со временем доступности, источником и качеством каждого входа.
    pub context: String,
}

impl Evidence {
    pub(crate) fn new(
        r: &Record,
        s: &Snapshot,
        ema_touch: Option<bool>,
    ) -> crate::archive::Result<Self> {
        let f = &r.features;
        let news = s.r09.value.as_ref().and_then(|items| {
            items
                .iter()
                .max_by_key(|event| (event.published, event.received, &event.id))
        });
        Ok(Self {
            hour_end: f.hour_end,
            hour_slope: f.slope,
            previous_contacts: f.previous_contacts,
            wedge: f.wedge(),
            ema_touch,
            external_falling: s.meta.value.as_ref().map(|m| m.falling),
            negative_surprise: news.and_then(|e| e.surprise).map(|v| v < 0),
            context: serde_json::to_string(s)?,
        })
    }

    /// Один код цены для зависимых признаков. Два последних кода нужны
    /// только для повторов без истории уровня и без клина.
    fn keys(&self) -> [Option<u8>; 5] {
        let previous = u8::from(self.previous_contacts > 0);
        let wedge = u8::from(self.wedge);
        [
            Some(2 * previous + wedge),
            self.external_falling.map(u8::from),
            self.negative_surprise.map(u8::from),
            Some(wedge),
            Some(previous),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Variant {
    Equal,
    Weighted,
}

const VARIANTS: [Variant; 2] = [Variant::Equal, Variant::Weighted];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mixture {
    pub weights: Prob,
    pub raw: Prob,
    pub alpha: Option<f64>,
    pub calibrated: Option<Prob>,
    /// До калибровки, по порядку групп. Веса оставшихся нормированы заново.
    pub without_group: [Option<Prob>; 3],
    pub without_level: Option<Prob>,
    pub without_wedge: Option<Prob>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Estimate {
    pub target: Target,
    pub counts: Counts,
    pub base: Option<Prob>,
    /// Порядок групп в массивах — цена, внешний ряд, новость.
    pub groups: [Option<Prob>; 3],
    /// При совпадении обучающих строк или источника — номер оставленной группы.
    pub duplicate_of: [Option<usize>; 3],
    /// Равные веса, затем веса по надёжности. Оба расчёта исследовательские.
    pub candidates: [Option<Mixture>; 2],
    pub published: Option<Prob>,
    pub reason: Option<String>,
    pub explanation: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Publication {
    pub batch: i64,
    pub calendar: i64,
    pub decision: i64,
    pub due: i64,
    pub evidence: Evidence,
    pub targets: [Estimate; 3],
    pub fact: Option<Fact>,
}

/// Время доступности и конец горизонта проверяются независимо. Для обучения
/// и настройки всегда применяется строгое отсечение, даже при полном повторе.
fn class(row: &Publication, target: Target, before: i64) -> Option<usize> {
    let fact = row.fact.as_ref()?;
    if fact.known >= before || row.due >= before {
        return None;
    }
    target.class(fact)
}

struct Frequencies {
    base: Counts,
    cells: [Counts; 5],
    duplicates: [Option<usize>; 3],
}

fn frequencies(
    past: &[Publication],
    target: Target,
    before: i64,
    now: &Evidence,
    sources: [&str; 3],
) -> Frequencies {
    let mut base = Counts::default();
    let mut cells = [Counts::default(); 5];
    let keys = now.keys();
    let mut same = [[true; 3]; 3];
    for row in past {
        let Some(y) = class(row, target, before) else {
            continue;
        };
        base.0[y] += 1;
        let old = row.evidence.keys();
        let matches: [_; 5] = std::array::from_fn(|i| keys[i].is_some() && keys[i] == old[i]);
        for (c, hit) in cells.iter_mut().zip(matches) {
            if hit {
                c.0[y] += 1;
            }
        }
        // Важен набор наблюдений, а не случайное равенство двух частот.
        for i in 1..3 {
            for j in 0..i {
                same[i][j] &= matches[i] == matches[j];
            }
        }
    }
    let duplicates = std::array::from_fn(|i| {
        (0..i).find(|&j| {
            sources[i] == sources[j]
                || (base.0 != [0; 3] && keys[i].is_some() && keys[j].is_some() && same[i][j])
        })
    });
    Frequencies {
        base,
        cells,
        duplicates,
    }
}

fn mix(inputs: [Option<Prob>; 3], mut weights: Prob) -> Option<(Prob, Prob)> {
    let sum = weights.iter().sum::<f64>();
    if !sum.is_finite() || sum <= 0.0 {
        return None;
    }
    let mut result = [0.; 3];
    for (input, w) in inputs.into_iter().zip(&mut weights) {
        if *w == 0. {
            continue;
        }
        *w /= sum;
        for (out, p) in result.iter_mut().zip(input?) {
            *out += *w * p;
        }
    }
    Some((result, weights))
}

fn mixture(
    groups: [Option<Prob>; 3],
    replacements: [Option<Prob>; 2],
    weights: Prob,
    base: Prob,
    alpha: Option<f64>,
) -> Option<Mixture> {
    let (raw, weights) = mix(groups, weights)?;
    let calibrated = alpha.map(|a| std::array::from_fn(|i| base[i] + a * (raw[i] - base[i])));
    let without_group = std::array::from_fn(|i| {
        let mut w = weights;
        w[i] = 0.;
        mix(groups, w).map(|v| v.0)
    });
    let [without_level, without_wedge] =
        replacements.map(|g| mix([g, groups[1], groups[2]], weights).map(|v| v.0));
    Some(Mixture {
        weights,
        raw,
        alpha,
        calibrated,
        without_group,
        without_level,
        without_wedge,
    })
}

struct Sample<'a> {
    rows: Vec<(&'a Estimate, usize)>,
    classes: Counts,
    eligible: usize,
    pending: usize,
    undefined: usize,
}

impl<'a> Sample<'a> {
    fn new(
        rows: &'a [Publication],
        target: Target,
        range: Range<i64>,
        include: impl Fn(&Estimate) -> bool,
    ) -> Self {
        let mut sample = Self {
            rows: vec![],
            classes: Counts::default(),
            eligible: 0,
            pending: 0,
            undefined: 0,
        };
        for r in rows.iter().filter(|r| range.contains(&r.decision)) {
            let Some(y) = class(r, target, range.end) else {
                if r.fact
                    .as_ref()
                    .is_some_and(|f| f.known < range.end && r.due < range.end)
                {
                    sample.undefined += 1;
                } else {
                    sample.pending += 1;
                }
                continue;
            };
            sample.eligible += 1;
            let e = &r.targets[target as usize];
            if include(e) {
                sample.classes.0[y] += 1;
                sample.rows.push((e, y));
            }
        }
        sample
    }

    fn coverage(&self) -> Option<f64> {
        share(self.rows.len(), self.eligible)
    }

    fn sufficient(&self) -> bool {
        self.classes.sufficient(self.coverage())
    }

    fn score(&self, get: impl Fn(&Estimate) -> Prob) -> Option<Score> {
        metrics::score(
            &self
                .rows
                .iter()
                .map(|(e, y)| (get(e), *y))
                .collect::<Vec<_>>(),
        )
    }
}

fn share(part: usize, total: usize) -> Option<f64> {
    match total {
        0 => None,
        n => Some(part as f64 / n as f64),
    }
}

fn reliability(past: &[Publication], target: Target, range: Range<i64>) -> Option<Prob> {
    let sample = Sample::new(past, target, range, |e| {
        e.groups.iter().all(Option::is_some)
    });
    sample.sufficient().then(|| {
        std::array::from_fn(|i| {
            let error: f64 = sample
                .rows
                .iter()
                .map(|(e, y)| metrics::brier(e.groups[i].unwrap(), *y))
                .sum();
            sample.rows.len() as f64 / error
        })
    })
}

fn calibrate(past: &[Publication], target: Target, range: Range<i64>, idx: usize) -> Option<f64> {
    let sample = Sample::new(past, target, range, |e| e.candidates[idx].is_some());
    if !sample.sufficient() {
        return None;
    }
    let (mut xy, mut xx) = (0., 0.);
    for (e, y) in sample.rows {
        let raw = e.candidates[idx].as_ref().unwrap().raw;
        for (k, (p, b)) in raw.into_iter().zip(e.base.unwrap()).enumerate() {
            xy += (p - b) * (f64::from(y == k) - b);
            xx += (p - b).powi(2);
        }
    }
    Some(if xx > 0. { (xy / xx).clamp(0., 1.) } else { 0. })
}

fn limits(p: &Protocol) -> (i64, i64) {
    let step = (p.holdout - p.calibration) / 3;
    (p.calibration + step, p.calibration + 2 * step)
}

fn base_approved(rows: &[Publication], target: Target, range: Range<i64>) -> bool {
    let sample = Sample::new(rows, target, range, |e| e.base.is_some());
    sample.sufficient()
        && sample
            .score(|e| e.base.unwrap())
            .is_some_and(|s| s.calibration_error <= 0.10)
}

pub(crate) fn predict(
    p: &Protocol,
    past: &[Publication],
    row: &Record,
    snapshot: &Snapshot,
    ema_touch: Option<bool>,
) -> crate::archive::Result<Publication> {
    let evidence = Evidence::new(row, snapshot, ema_touch)?;
    let at = row.decision;
    let (start_cal, start_check) = limits(p);
    let profile = &snapshot.profile;
    let targets = TARGETS.map(|target| {
        let f = frequencies(
            past,
            target,
            at.min(p.calibration),
            &evidence,
            [&p.key, &profile.external, &profile.source],
        );
        let base = f.base.probabilities();
        let [price, external, news, no_level, no_wedge] = f.cells.map(Counts::probabilities);
        let groups = [price, external, news];
        let candidates = std::array::from_fn(|idx| {
            let mut weights = match VARIANTS[idx] {
                Variant::Equal => [1.; 3],
                Variant::Weighted if at >= start_cal => {
                    reliability(past, target, p.calibration..start_cal)?
                }
                Variant::Weighted => return None,
            };
            for (w, dup) in weights.iter_mut().zip(f.duplicates) {
                if dup.is_some() {
                    *w = 0.;
                }
            }
            let alpha = (at >= start_check)
                .then(|| calibrate(past, target, start_cal..start_check, idx))
                .flatten();
            mixture(groups, [no_level, no_wedge], weights, base?, alpha)
        });
        let reason = if base.is_none() {
            Some("Менее шести завершённых наблюдений или представлен не каждый класс.")
        } else if at < p.holdout {
            Some("Окно проверки базы ещё не закрыто.")
        } else if !base_approved(past, target, start_check..p.holdout) {
            Some("Недостаточная выборка или ошибка калибровки базы выше 0,10.")
        } else {
            None
        }
        .map(str::to_owned);
        let published = base.filter(|_| reason.is_none());
        let mut estimate = Estimate {
            target,
            counts: f.base,
            base,
            groups,
            duplicate_of: f.duplicates,
            candidates,
            published,
            reason,
            explanation: String::new(),
        };
        estimate.explanation = explain(&evidence, &estimate);
        estimate
    });
    Ok(Publication {
        batch: row.batch,
        decision: at,
        due: row.due(),
        calendar: row.calendar,
        evidence,
        targets,
        fact: None,
    })
}

fn explain(x: &Evidence, e: &Estimate) -> String {
    let mut parts = vec!["H1 снижается. На M5 цена подошла к поддержке сверху. Гипотеза отскока противоречит направлению H1. Пробой также возможен."];
    parts.push(match x.ema_touch {
        None => "EMA(3) не готова.",
        Some(true) => "Свеча коснулась EMA(3).",
        Some(false) => "Касания EMA(3) нет.",
    });
    parts.push(if x.wedge {
        "Подтверждён сужающийся клин."
    } else {
        "Клин не подтверждён."
    });
    parts.push(
        "Уровень, клин, EMA и R05 относятся к одной цене. Отдельных голосов для EMA и R05 нет.",
    );
    if x.external_falling.is_none() {
        parts.push("Внешний ряд недоступен.");
    }
    if x.negative_surprise.is_none() {
        parts.push("Нет доступного отклонения новости от ожидания.");
    }
    if x.external_falling
        .zip(x.negative_surprise)
        .is_some_and(|(a, b)| a != b)
    {
        parts.push("Снижение внешнего ряда и отрицательный сюрприз не совпадают. Их связь с исходом проверяется отдельно.");
    }
    if e.duplicate_of.iter().any(Option::is_some) {
        parts.push("Дублирующий вход исключён из смеси.");
    }
    if e.candidates[0].is_none() {
        parts.push("Для смеси недостаёт входов или наблюдений в группе.");
    }
    if let Some(m) = &e.candidates[0] {
        let winner = |p: Prob| (0..3).find(|&i| (0..3).all(|j| i == j || p[i] > p[j]));
        if let Some(best) = winner(m.raw) {
            for (i, label) in [
                "Цена указывает на другой исход.",
                "Внешний ряд указывает на другой исход.",
                "Новости указывают на другой исход.",
            ]
            .into_iter()
            .enumerate()
            {
                if m.weights[i] > 0. && e.groups[i].and_then(winner).is_some_and(|g| g != best) {
                    parts.push(label);
                }
            }
        }
    }
    parts.push(
        e.reason.as_deref().unwrap_or(
            "База прошла проверку. Опубликована её частота. Смеси проверяются отдельно.",
        ),
    );
    parts.join(" ")
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Evaluation {
    pub eligible: usize,
    pub pending: usize,
    pub undefined: usize,
    pub classes: Counts,
    pub coverage: Option<f64>,
    pub abstention: Option<f64>,
    pub base: Option<Score>,
    pub raw: [Option<Score>; 2],
    pub candidates: [Option<Score>; 2],
    pub gains: [Option<[f64; 2]>; 2],
    pub passed: [bool; 2],
}

fn evaluate(rows: &[Publication], target: Target, range: Range<i64>) -> Evaluation {
    let sample = Sample::new(rows, target, range, |e| {
        e.candidates
            .iter()
            .all(|m| m.as_ref().is_some_and(|v| v.calibrated.is_some()))
    });
    let base = sample.score(|e| e.base.unwrap());
    let prediction = |e: &Estimate, i: usize| e.candidates[i].as_ref().unwrap().calibrated.unwrap();
    let raw = std::array::from_fn(|i| sample.score(|e| e.candidates[i].as_ref().unwrap().raw));
    let candidates: [_; 2] = std::array::from_fn(|i| sample.score(|e| prediction(e, i)));
    let gains: [_; 2] = std::array::from_fn(|i| {
        metrics::block_interval(
            &sample
                .rows
                .iter()
                .map(|(e, y)| (e.base.unwrap(), prediction(e, i), *y))
                .collect::<Vec<_>>(),
        )
    });
    let passed = std::array::from_fn(|i| {
        sample.sufficient()
            && matches!((&base,&candidates[i],gains[i]),
            (Some(b),Some(c),Some([lo,_])) if b.brier-c.brier >= 0.01 && lo > 0. && c.calibration_error <= 0.10)
    });
    Evaluation {
        eligible: sample.eligible,
        pending: sample.pending,
        undefined: sample.undefined,
        classes: sample.classes,
        coverage: sample.coverage(),
        abstention: sample.coverage().map(|c| 1. - c),
        base,
        raw,
        candidates,
        gains,
        passed,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Trial {
    pub target: Target,
    pub validation: Evaluation,
    pub selected: Option<Variant>,
    pub holdout: Evaluation,
    pub confirmed: bool,
    pub published: Option<Score>,
    pub refusals: usize,
    pub refusal_rate: Option<f64>,
}

pub(crate) fn report(p: &Protocol, rows: &[Publication]) -> [Trial; 3] {
    let (_, check) = limits(p);
    TARGETS.map(|target| {
        let validation = evaluate(rows, target, check..p.holdout);
        let selected = VARIANTS
            .into_iter()
            .filter(|v| validation.passed[*v as usize])
            .min_by(|a, b| {
                let err = |v: Variant| validation.candidates[v as usize].as_ref().unwrap().brier;
                err(*a).total_cmp(&err(*b))
            });
        let holdout = evaluate(rows, target, p.holdout..p.end);
        let confirmed = selected.is_some_and(|v| holdout.passed[v as usize]);
        let posted = Sample::new(rows, target, p.holdout..p.end, |e| e.published.is_some());
        let published = posted.score(|e| e.published.unwrap());
        let estimates = rows
            .iter()
            .filter(|r| (p.holdout..p.end).contains(&r.decision));
        let n = estimates.clone().count();
        let refusals = estimates
            .filter(|r| r.targets[target as usize].published.is_none())
            .count();
        Trial {
            target,
            validation,
            selected,
            holdout,
            confirmed,
            published,
            refusals,
            refusal_rate: share(refusals, n),
        }
    })
}
