//! Замороженный опыт P6, meta/1. Порядок классов задан в docs/H1-H2.md.
#[path = "meta/sample.rs"]
mod sample;
use alladin::{
    archive::Result,
    research::meta::{Publication, Trial},
};
use sample::{sample, DAY, DAYS};
use serde_json::json;

fn run(reverse: bool) -> Result<(Vec<Publication>, [Trial; 3])> {
    let (mut db, p, profile, journal, end) = sample(reverse, DAYS)?;
    db.research(&p, end)?;
    let rows = db.meta(&p, end, &profile, &journal, 1)?;
    let report = db.meta_report(&p, end)?;
    assert_eq!(db.meta(&p, end, &profile, &journal, 1)?, rows);
    Ok((rows, report))
}

fn main() -> Result<()> {
    let (rows, report) = run(false)?;
    let example = rows.iter().find(|r| {
        r.decision >= 306 * DAY
            && r.evidence.wedge
            && r.evidence.ema_touch == Some(true)
            && r.evidence.external_falling != r.evidence.negative_surprise
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({"n":rows.len(),"trial":report,"example":example}))?
    );
    Ok(())
}

#[test]
fn holdout_permutation_preserves_estimates_selection_and_inputs() -> Result<()> {
    let (original, a) = run(false)?;
    let (permuted, b) = run(true)?;
    assert_eq!(original.len(), DAYS as usize);
    assert_eq!(original.len(), permuted.len());
    let mut different = 0;
    for (mut x, mut y) in original.into_iter().zip(permuted) {
        different += usize::from(x.fact.take() != y.fact.take());
        assert_eq!(x, y);
        for estimate in x.targets {
            assert_ne!(estimate.published.is_some(), estimate.reason.is_some());
            for candidate in estimate.candidates.into_iter().flatten() {
                for p in [
                    Some(candidate.raw),
                    candidate.calibrated,
                    Some(candidate.weights),
                    candidate.without_level,
                    candidate.without_wedge,
                ]
                .into_iter()
                .chain(candidate.without_group)
                .flatten()
                {
                    assert!(p.iter().all(|v| (0.0..=1.0).contains(v)));
                    assert!((p.iter().sum::<f64>() - 1.).abs() <= 1e-12);
                }
            }
        }
    }
    assert_eq!(different, 28);
    // Независимая сверка частот с рациональной арифметикой по протоколу.
    let reference = [
        [0.6655239261299867, 0.6702599376511746, 0.6703273132544758],
        [0.6713192531374349; 3],
        [0.6725386740762709, 0.6603939516731707, 0.6614218398491621],
    ];
    for (trial, expected) in a.iter().zip(reference) {
        let holdout = &trial.holdout;
        assert!(trial.selected.is_none() && !trial.confirmed);
        assert_eq!(trial.refusals, 0);
        assert_eq!(holdout.coverage, Some(1.));
        for (score, truth) in std::iter::once(&holdout.base)
            .chain(&holdout.candidates)
            .zip(expected)
        {
            assert!((score.as_ref().unwrap().brier - truth).abs() < 1e-12);
        }
    }
    println!("Изменившихся фактов {different}");
    for (x, y) in a.into_iter().zip(b) {
        assert_eq!(x.validation, y.validation);
        assert_eq!(x.selected, y.selected);
    }
    Ok(())
}
