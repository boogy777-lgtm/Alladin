use alladin::{
    analysis::{Boundary, Reaction},
    archive::{market::*, Result},
    episodes::{Attempt, Direction, Hypothesis, Manual, Origin, Role, Settings},
    frames::{Frame, Partial},
    geometry,
    study::Snapshot,
};

const STEP: i64 = 300;
const LEVEL: [i64; 4] = [100; 4];
type Prices = [i64; 4];

struct Input {
    series: Series,
    calendar: Calendar,
    rows: Vec<Revision<Candle>>,
}

impl Input {
    fn new(data: &[Prices]) -> Self {
        let series = Series {
            source: "SIM".into(),
            venue: "SIM".into(),
            instrument: "A".into(),
            mode: "REG".into(),
            period_seconds: STEP,
            currency: "RUB".into(),
            calendar: "UTC".into(),
            adjustment: Adjustment::Raw,
        };
        let calendar = Calendar {
            rev: 1,
            received: 0,
            confirmed: Some(0),
            data: (0..data.len() as i64)
                .map(|n| Window {
                    start: n * STEP,
                    end: (n + 1) * STEP,
                    tick_micros: 1,
                    units_per_base: 1,
                })
                .collect(),
        };
        let rows = data
            .iter()
            .zip(&calendar.data)
            .map(|(&ohlc, w)| Revision {
                rev: 1,
                confirmed: Some(w.end),
                received: w.end,
                data: Candle {
                    start: w.start,
                    end: w.end,
                    quote: Some(Quote { ohlc, volume: 1 }),
                },
            })
            .collect();
        Self {
            series,
            calendar,
            rows,
        }
    }
    fn sync(&self, market: &mut Market, from: usize, to: usize) -> Result<i64> {
        market.sync(
            self.rows[to - 1].received,
            &[Packet {
                key: "A",
                series: &self.series,
                calendar: (from == 0).then_some(&self.calendar),
                observations: &self.rows[from..to],
            }],
        )
    }
}

fn settings() -> Settings {
    Settings {
        manual: vec![Manual {
            id: "support".into(),
            revision: 1,
            entered: 0,
            low: 99,
            high: 101,
        }],
        automatic: false,
        periods: vec![],
        horizon: 3,
        upper: 3,
        lower: 1,
        ..Default::default()
    }
}

fn run(data: &[Prices], cfg: &Settings) -> Result<Snapshot> {
    let mut m = Market::open(":memory:")?;
    let batch = Input::new(data).sync(&mut m, 0, data.len())?;
    let full = m.study("A", Frame::Native, batch, cfg)?;
    assert_eq!(
        m.resume_study("A", Frame::Native, batch, cfg)?,
        (full.clone(), data.len())
    );
    assert_eq!(
        m.resume_study("A", Frame::Native, batch, cfg)?,
        (full.clone(), 0)
    );
    Ok(full)
}
fn last(s: &Snapshot) -> &Attempt {
    s.study.tracks[0].last.as_ref().unwrap()
}

#[test]
fn mirrored_bounce_return_break_and_gap() -> Result<()> {
    for role in [Role::Support, Role::Resistance] {
        let mirror = |b: &[Prices]| -> Vec<_> {
            if role == Role::Support {
                b.to_vec()
            } else {
                b.iter()
                    .map(|[o, h, l, c]| [200 - o, 200 - l, 200 - h, 200 - c])
                    .collect()
            }
        };
        let bounce = run(&mirror(&[[104; 4], [103, 106, 98, 102]]), &settings())?;
        let a = last(&bounce);
        assert!(a.pierced && a.returned);
        assert_eq!(
            (a.role, a.reaction, a.direction, a.path),
            (
                role,
                Reaction::Bounce,
                Direction::Pending,
                Boundary::Pending
            )
        );
        assert_eq!(
            a.hypotheses(),
            [Hypothesis::Hold(role), Hypothesis::Break(role)]
        );
        let broken = run(
            &mirror(&[[104; 4], [102, 102, 97, 98], [97; 4], LEVEL]),
            &settings(),
        )?;
        assert_eq!(last(&broken).reaction, Reaction::Break);
        assert!(!last(&broken).returned);
        let back = run(
            &mirror(&[[104; 4], [102, 102, 97, 98], LEVEL, [102; 4]]),
            &settings(),
        )?;
        assert!(last(&back).returned && last(&back).oscillating());
        assert_eq!(last(&back).reaction, Reaction::Bounce);
        let gap = run(&mirror(&[[104; 4], [98; 4]]), &settings())?;
        assert_eq!((gap.study.gaps, gap.study.contacts), (1, 0));
    }
    Ok(())
}

#[test]
fn equal_final_close_has_three_different_first_hits() -> Result<()> {
    for (first, boundary) in [
        ([100, 103, 100, 100], Boundary::Upper),
        ([100, 100, 99, 100], Boundary::Lower),
        ([100, 103, 99, 100], Boundary::Ambiguous),
    ] {
        let s = run(
            &[[105; 4], [101, 110, 90, 102], first, LEVEL, [104; 4]],
            &settings(),
        )?;
        let a = last(&s);
        assert_eq!(
            (a.reaction_known, a.path_known, a.known),
            (Some(600), Some(900), 1500)
        );
        assert_eq!(a.zone.age_at(a.contact.known), Some(600));
        assert_eq!(
            (a.reaction, a.entry, a.direction, a.path),
            (Reaction::Bounce, Some(100), Direction::Up, boundary)
        );
    }
    let mut cfg = settings();
    cfg.flat_bps = 100;
    let gap = run(
        &[[105; 4], LEVEL, LEVEL, [104, 106, 90, 100], [101; 4]],
        &cfg,
    )?;
    assert_eq!(
        (last(&gap).path, last(&gap).direction),
        (Boundary::Upper, Direction::Flat)
    );
    let lower = run(&[[105; 4], LEVEL, LEVEL, [98, 106, 90, 100], [97; 4]], &cfg)?;
    assert_eq!(
        (last(&lower).path, last(&lower).direction),
        (Boundary::Lower, Direction::Down)
    );
    let expired = run(&[[105; 4], LEVEL, LEVEL, LEVEL, LEVEL], &cfg)?;
    assert_eq!(
        (last(&expired).reaction, last(&expired).path),
        (Reaction::Timeout, Boundary::Timeout)
    );
    Ok(())
}

#[test]
fn nested_origins_count_once_until_expiry_and_rearm() -> Result<()> {
    let mut cfg = settings();
    cfg.manual.push(Manual {
        id: "x".into(),
        revision: 1,
        entered: 0,
        low: 100,
        high: 100,
    });
    let s = run(
        &[[105; 4], LEVEL, LEVEL, LEVEL, LEVEL, LEVEL, [95; 4], LEVEL],
        &cfg,
    )?;
    assert_eq!((s.study.tracks.len(), s.study.contacts), (1, 2));
    assert_eq!(last(&s).zone.origins.len(), 2);
    assert_eq!(
        (last(&s).role, s.study.tracks[0].role_changes),
        (Role::Resistance, 1)
    );
    let mut rev = cfg.manual[0].clone();
    rev.revision = 2;
    rev.entered = 2 * STEP;
    rev.low = 110;
    rev.high = 115;
    cfg.manual.push(rev);
    let s = run(&[[105; 4], LEVEL, LEVEL, LEVEL], &cfg)?;
    assert_eq!(s.study.contacts, 1);
    assert_eq!(last(&s).zone.bounds, [99_000_000, 101_000_000]);
    Ok(())
}

#[test]
fn frozen_wedge_and_its_exit_are_independent_of_the_price_target() -> Result<()> {
    let mut cfg = settings();
    cfg.manual[0].entered = 5 * STEP;
    let data = [
        [115; 4],
        [120; 4],
        [100; 4],
        [114; 4],
        [98; 4],
        [102; 4],
        [102, 102, 100, 100],
        [106; 4],
    ];
    let s = run(&data, &cfg)?;
    let a = last(&s);
    assert_eq!(a.wedge.unwrap().confirmed, 1800);
    assert_eq!(a.hypotheses().len(), 4);
    assert_eq!(a.wedge_exit.unwrap().direction, geometry::Direction::Up);
    assert_eq!(
        (a.path, a.direction),
        (Boundary::Pending, Direction::Pending)
    );
    Ok(())
}

#[test]
fn automatic_levels_use_confirmed_pivots_and_previous_ema() -> Result<()> {
    let mut cfg = Settings {
        periods: vec![3],
        tolerance: 0,
        ..Default::default()
    };
    let s = run(
        &[[100; 4], LEVEL, LEVEL, [110; 4], [108, 109, 105, 106]],
        &cfg,
    )?;
    let a = s
        .study
        .tracks
        .iter()
        .filter_map(|t| t.last.as_ref())
        .find(|a| matches!(a.zone.origins[0], Origin::Ema { .. }))
        .unwrap();
    assert_eq!(a.zone.bounds, [105_000_000; 2]);
    assert_eq!(s.study.bands[0].value(), Some(105_500_000));
    cfg.periods.clear();
    let s = run(
        &[
            [115; 4],
            [120; 4],
            LEVEL,
            [114; 4],
            [116; 4],
            [118, 120, 115, 117],
        ],
        &cfg,
    )?;
    let a = s
        .study
        .tracks
        .iter()
        .filter_map(|t| t.last.as_ref())
        .find(|a| matches!(&a.zone.origins[0],Origin::Historical(p) if p.price==120))
        .unwrap();
    assert_eq!((a.role, a.zone.origins[0].known()), (Role::Resistance, 900));
    assert!(s
        .study
        .tracks
        .iter()
        .flat_map(|t| &t.zone.origins)
        .any(|o| matches!(o, Origin::Fibonacci { ratio: 618, .. })));
    Ok(())
}

#[test]
fn declining_h1_and_m5_bounce_share_one_decision() -> Result<()> {
    let mut data = vec![[120; 4]; 12];
    data.extend([[110; 4]; 12]);
    data.push([105, 105, 100, 103]);
    data.extend([[130; 4]; 11]);
    let input = Input::new(&data);
    let mut m = Market::open(":memory:")?;
    let batch = input.sync(&mut m, 0, 25)?;
    let h1 = Frame::Fixed {
        seconds: 3600,
        anchor: 0,
        partial: Partial::Keep,
    };
    let mut cfg = settings();
    cfg.periods = vec![1];
    let lower = m.study("A", Frame::Native, batch, &cfg)?;
    let higher = m.study("A", h1, batch, &cfg)?;
    assert_eq!(higher.decision, lower.decision);
    assert_eq!(higher.study.closed, Some(7200));
    assert_eq!(
        higher.study.bands[0].interaction().unwrap().slope,
        -10_000_000
    );
    assert_eq!(last(&lower).reaction, Reaction::Bounce);
    input.sync(&mut m, 25, 36)?;
    assert_eq!(m.study("A", h1, batch, &cfg)?, higher);
    assert_eq!(m.study("A", Frame::Native, batch, &cfg)?, lower);
    Ok(())
}

#[test]
fn restart_correction_withdrawal_and_recovery_preserve_prior_cuts() -> Result<()> {
    let mut input = Input::new(&[[105; 4], LEVEL, [100, 103, 100, 100], LEVEL, [104; 4]]);
    let file = std::env::temp_dir().join(format!("alladin-p5-{}.db", std::process::id()));
    let mut m = Market::open(&file)?;
    let cfg = settings();
    let first = input.sync(&mut m, 0, 2)?;
    let (contact, _) = m.resume_study("A", Frame::Native, first, &cfg)?;
    drop(m);
    let mut m = Market::open(&file)?;
    let original = input.sync(&mut m, 2, 5)?;
    let (before, steps) = m.resume_study("A", Frame::Native, original, &cfg)?;
    assert_eq!(steps, 3);
    assert_eq!(last(&before).path, Boundary::Upper);
    for (rev, price) in [
        (2, Some([100, 100, 98, 100])),
        (3, None),
        (4, Some([100, 103, 98, 100])),
    ] {
        input.rows[2].rev = rev;
        input.rows[2].received = 5 * STEP + rev;
        input.rows[2].data.quote = price.map(|ohlc| Quote { ohlc, volume: 1 });
        let batch = input.sync(&mut m, 2, 3)?;
        let (s, steps) = m.resume_study("A", Frame::Native, batch, &cfg)?;
        assert_eq!(s, m.study("A", Frame::Native, batch, &cfg)?);
        if rev == 3 {
            assert_eq!(
                (s.gap, steps, last(&s).path),
                (Some(600), 0, Boundary::Pending)
            );
        } else {
            assert_eq!(steps, 3);
            assert_eq!(
                last(&s).path,
                if rev == 2 {
                    Boundary::Lower
                } else {
                    Boundary::Ambiguous
                }
            );
        }
        assert_eq!(m.study("A", Frame::Native, first, &cfg)?, contact);
        assert_eq!(m.study("A", Frame::Native, original, &cfg)?, before);
    }
    drop(m);
    std::fs::remove_file(file)?;
    Ok(())
}

#[test]
fn all_ema_periods_on_m5_and_m15_match_p3_after_partitioned_import() -> Result<()> {
    use alladin::{
        engine::Value,
        plan::{Node, Plan},
    };
    let cfg = Settings::default();
    let data: Vec<_> = (0..621)
        .map(|i| {
            let p = 10000 + (37 * i) % 59;
            [p, p + 5, p - 5, p + 1]
        })
        .collect();
    let input = Input::new(&data);
    let mut m = Market::open(":memory:")?;
    let mut start = 0;
    for end in [55, 200, 415, 620, 621] {
        let batch = input.sync(&mut m, start, end)?;
        for (frame, stride) in [
            (Frame::Native, 1),
            (
                Frame::Fixed {
                    seconds: 900,
                    anchor: 0,
                    partial: Partial::Keep,
                },
                3,
            ),
        ] {
            let (s, steps) = m.resume_study("A", frame, batch, &cfg)?;
            assert_eq!(s, m.study("A", frame, batch, &cfg)?);
            assert_eq!(steps, end / stride - start / stride);
            let mut nodes = vec![Node::Bars {
                id: "bars".into(),
                key: "A".into(),
                currency: "RUB".into(),
                frame,
            }];
            nodes.extend(cfg.periods.iter().map(|&period| Node::Ema {
                id: period.to_string(),
                input: "bars".into(),
                currency: "RUB".into(),
                period,
            }));
            let reference = m.evaluate(&Plan { version: 1, nodes }, batch)?;
            for band in s.study.bands {
                let v = band.value().map(Value::Ready).unwrap_or(Value::Warmup {
                    bars: band.count(),
                    period: band.period(),
                });
                assert_eq!(reference.outputs[&band.period().to_string()].value, v);
            }
        }
        start = end;
    }
    Ok(())
}

#[test]
fn active_ema_does_not_hide_a_different_manual_zone() -> Result<()> {
    for (sign, role) in [(1, Role::Support), (-1, Role::Resistance)] {
        let mut cfg = settings();
        cfg.periods = vec![3];
        cfg.tolerance = 0;
        cfg.manual[0].low = if sign > 0 { 111 } else { 86 };
        cfg.manual[0].high = cfg.manual[0].low + 3;
        // При знаке +1 цена касается EMA3 = 105, затем уходит за зону 111–114.
        // К следующему контакту EMA3 = 112,5, но первая попытка ещё не завершена.
        let rows = [100, 100, 100, 110, 105, 120, 112].map(|p| [100 + (p - 100) * sign; 4]);
        let input = Input::new(&rows);
        let mut m = Market::open(":memory:")?;
        let first = input.sync(&mut m, 0, 6)?;
        let (before, _) = m.resume_study("A", Frame::Native, first, &cfg)?;
        assert_eq!((before.study.contacts, before.study.gaps), (1, 1));
        let next = input.sync(&mut m, 6, 7)?;
        let (after, steps) = m.resume_study("A", Frame::Native, next, &cfg)?;
        assert_eq!(steps, 1);
        assert_eq!(after, m.study("A", Frame::Native, next, &cfg)?);
        assert_eq!(before, m.study("A", Frame::Native, first, &cfg)?);
        assert_eq!((after.study.contacts, after.study.gaps), (2, 1));
        let tracks = &after.study.tracks;
        assert_eq!(tracks.len(), 2);
        let ema = tracks[0].last.as_ref().unwrap();
        let manual = tracks[1].last.as_ref().unwrap();
        assert_eq!((ema.contact.end, manual.contact.end), (1500, 2100));
        assert_eq!(manual.role, role);
        assert!(matches!(
            manual.zone.origins.as_slice(),
            [Origin::Manual(_)]
        ));
    }
    Ok(())
}

#[test]
fn gap_requires_both_ranges_to_clear_the_same_ema_band() -> Result<()> {
    let cfg = Settings {
        automatic: false,
        periods: vec![3],
        tolerance: 0,
        ..Settings::default()
    };
    for sign in [1, -1] {
        // EMA3 переходит со 100 на 150. При цене 120 предыдущая свеча
        // 101–200 уже пересекала 150. Отдельно проверяем точное касание.
        for (low, gaps) in [(101, 0), (150, 0), (151, 1)] {
            let previous = if sign > 0 {
                [low, 200, low, 200]
            } else {
                [-low, -low, -200, -200]
            };
            let mut rows = [[100 * sign; 4]; 5];
            rows[3] = previous;
            rows[4] = [120 * sign; 4];
            let input = Input::new(&rows);
            let mut m = Market::open(":memory:")?;
            let first = input.sync(&mut m, 0, 4)?;
            m.resume_study("A", Frame::Native, first, &cfg)?;
            let cut = input.sync(&mut m, 4, 5)?;
            let (after, steps) = m.resume_study("A", Frame::Native, cut, &cfg)?;
            assert_eq!(steps, 1);
            assert_eq!(after, m.study("A", Frame::Native, cut, &cfg)?);
            assert_eq!((after.study.gaps, after.study.contacts), (gaps, 0));
        }
    }
    Ok(())
}
