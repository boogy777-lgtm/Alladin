//! Опыт H1 и H2. Локальный ряд SUPPORT, цена в миллионных долях рубля.
use alladin::{
    archive::{market::*, Result},
    episodes::{Manual, Settings},
    research::Protocol,
};

const DAY: i64 = 86_400;
const STEP: i64 = 300;

fn prices(day: i64, slot: i64) -> [i64; 4] {
    let strong = day / 4 % 2 == 0;
    let wedge = day / 8 % 2 == 0;
    let reaction = [102, 98, 100][(day % 3) as usize];
    match slot {
        0..=11 => [if strong { 180 } else { 170 }; 4],
        12..=23 => [if strong { 150 } else { 165 }; 4],
        24..=29 if wedge => [[125, 130, 110, 124, 108, 112][(slot - 24) as usize]; 4],
        24..=29 => [112 + (29 - slot) * 5; 4],
        30 => [100; 4],
        // Первая свеча после касания. Выход определяется диапазоном,
        // реакция — закрытиями, направление — последней свечой.
        31 if day % 19 == 0 => [100, 110, 90, reaction],
        31 => match day / 9 % 3 {
            0 => [100, 110, 98, reaction],
            1 => [100, 102, 90, reaction],
            _ => [100, 102, 98, reaction],
        },
        32..=41 => [reaction; 4],
        42 => [reaction, 103, 97, [103, 97, 100][(day / 3 % 3) as usize]],
        _ => unreachable!(),
    }
}

fn sample(reverse: bool) -> Result<(Market, Protocol, i64)> {
    let mut db = Market::open(":memory:")?;
    let series = Series {
        source: "SIM".into(),
        venue: "OFFLINE".into(),
        instrument: "SUPPORT".into(),
        mode: "REG".into(),
        period_seconds: STEP,
        currency: "RUB".into(),
        calendar: "UTC".into(),
        adjustment: Adjustment::Raw,
    };
    let protocol = Protocol {
        key: series.instrument.clone(),
        settings: Settings {
            automatic: false,
            periods: vec![],
            manual: (1..=30)
                .map(|revision| Manual {
                    id: "A".into(),
                    revision,
                    entered: i64::from(revision - 1) * 4 * DAY,
                    low: 99,
                    high: 100,
                })
                .collect(),
            ..Settings::default()
        },
        calibration: 60 * DAY,
        holdout: 90 * DAY,
        end: 120 * DAY,
    };
    let calendar = Calendar {
        rev: 1,
        received: 0,
        confirmed: Some(0),
        data: (0..120)
            .flat_map(|day| (0..43).map(move |slot| day * DAY + slot * STEP))
            .map(|start| Window {
                start,
                end: start + STEP,
                tick_micros: 1,
                units_per_base: 1,
            })
            .collect(),
    };
    for session in calendar.data.as_chunks::<43>().0 {
        // В первом срезе нет ни одной свечи после контакта.
        for windows in [&session[..31], &session[31..]] {
            let observations: Vec<_> = windows
                .iter()
                .map(|w| Revision {
                    rev: 1,
                    confirmed: Some(w.end),
                    received: w.end,
                    data: Candle {
                        start: w.start,
                        end: w.end,
                        quote: Some(Quote {
                            ohlc: {
                                let day = w.start / DAY;
                                let slot = w.start % DAY / STEP;
                                // Только в отрицательном тесте переставляем исходы
                                // после контакта, сохраняя подходы и отбор.
                                let swap = reverse && day >= 90 && slot >= 31;
                                prices(if swap { 209 - day } else { day }, slot)
                            },
                            volume: 1,
                        }),
                    },
                })
                .collect();
            db.sync(
                windows.last().unwrap().end,
                &[Packet {
                    key: &protocol.key,
                    series: &series,
                    calendar: (windows[0].start == 0).then_some(&calendar),
                    observations: &observations,
                }],
            )?;
        }
    }
    let end = db.observe_at(protocol.end)?;
    Ok((db, protocol, end))
}

fn main() -> Result<()> {
    let (mut db, protocol, batch) = sample(false)?;
    let report = db.research(&protocol, batch)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

#[test]
fn holdout_keeps_the_calibration_winner_for_each_target() -> Result<()> {
    use alladin::research::{Counts, Model, Target, Verdict};

    let (mut db, protocol, batch) = sample(false)?;
    let before = db.research(&protocol, 179)?;
    assert!(before.targets.iter().all(|e| e.selected.is_none()));
    let first = db.research(&protocol, 181)?;
    let partial = db.research(&protocol, batch - 1)?;
    assert!(!partial.complete);
    assert!(partial.targets.iter().all(|t| t.h2.candidates.is_empty()));
    let report = db.research(&protocol, batch)?;
    assert!(report.complete);
    assert_eq!(report.targets[2].training_classes, Counts([22, 17, 17]));
    assert_eq!((batch, report.training), (241, 60));
    // Эталон по остаткам номера суток в протоколе. В каждой строке заданы
    // числа исходов без клина и с клином, затем Брайер базы и её варианта H2.
    let expected = [
        (
            Target::Reaction,
            [5, 4, 5],
            [5, 6, 5],
            2.0 / 3.0,
            0.665928886435,
        ),
        (
            Target::Direction,
            [6, 5, 3],
            [6, 4, 6],
            0.665003779289,
            0.662353245981,
        ),
        (
            Target::FirstBoundary,
            [4, 5, 4],
            [4, 6, 5],
            0.679525587885,
            0.704802827381,
        ),
    ];
    for (row, (target, plain, wedge, base, candidate)) in report.targets.iter().zip(expected) {
        assert_eq!(row.target, target);
        assert_eq!(row.selected, Some(Model::Base));
        assert_eq!(row.h1.batches, row.h2.batches);
        assert_eq!(row.h2.by_wedge, [Counts(plain), Counts(wedge)]);
        let variant = &row.h2.candidates[0];
        assert_eq!(variant.model, Model::Base);
        assert_eq!(variant.verdict, Verdict::Unconfirmed);
        assert!((row.h2.reference.as_ref().unwrap().brier - base).abs() < 1e-12);
        assert!((variant.score.as_ref().unwrap().brier - candidate).abs() < 1e-12);
    }
    // В финале TrendZone точнее базы для направления. Этот выигрыш
    // не должен менять выбор, сделанный по предыдущим 30 суткам.
    let direction = &report.targets[1].h1;
    assert_eq!(direction.candidates[1].verdict, Verdict::Descriptive);
    assert_eq!(
        report.targets[2].h2.upper_share_change,
        Some(4. / 15. - 4. / 13.)
    );
    assert!(
        direction.candidates[1].score.as_ref().unwrap().brier
            < direction.reference.as_ref().unwrap().brier
    );
    // В другом архиве сразу обрабатываем всю историю с переставленными
    // будущими траекториями. В исходном расчёте было несколько приращений.
    let (mut reversed, _, _) = sample(true)?;
    let changed = reversed.research(&protocol, batch)?;
    assert_ne!(changed, report);
    assert_eq!(first, reversed.research(&protocol, 181)?);
    assert_eq!(
        db.journal(&protocol, 181)?,
        reversed.journal(&protocol, 181)?
    );
    let mut a = db.journal(&protocol, batch)?;
    let mut b = reversed.journal(&protocol, batch)?;
    assert_eq!(a.len(), 120);
    let mut changed = 0;
    for (x, y) in a.iter_mut().zip(&mut b) {
        changed += usize::from(x.fact.take() != y.fact.take());
    }
    assert_eq!(changed, 28);
    assert_eq!(a, b);
    Ok(())
}
