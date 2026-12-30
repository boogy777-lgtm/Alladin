use alladin::{
    portfolio::{self, Balance, Portfolio, Position},
    risk::{self, paths::*, Stats},
};
use std::collections::BTreeMap;

fn plan() -> Plan {
    Plan {
        instrument: "A".into(),
        decision: 100,
        due: 200,
        lots: 1,
        buy_slip_per_lot: 40,
        sell_slip_per_lot: 90,
        borrow_per_short_lot: 100,
        max_lots: Some(1),
        borrow_available: Some(true),
        margin_bps: Some(5000),
        collateral_minor: Some(1_000_000),
        ..Plan::default()
    }
}

fn book(lots: i64, basket: bool) -> Portfolio {
    let a = Position {
        instrument: "A".into(),
        lots,
        units_per_lot: 1,
        price_minor: Some(100_000),
        buy_fee_per_lot_minor: 60,
        sell_fee_per_lot_minor: 110,
    };
    let mut positions = vec![a.clone()];
    if basket {
        positions.push(Position {
            instrument: "B".into(),
            lots: 1,
            price_minor: Some(200_000),
            ..a
        });
    }
    Portfolio {
        base: "RUB".into(),
        schema: 1,
        revision: 1,
        observed_at: 99,
        available_at: 100,
        balances: vec![Balance {
            currency: "RUB".into(),
            cash_minor: 1_000_000,
            fx_ppm: Some(1_000_000),
            positions,
        }],
    }
}

fn mark(price_minor: i64) -> Mark {
    Mark {
        price_minor,
        income_minor: 0,
    }
}

fn seven() -> Vec<Weighted> {
    [200, 300, 3000, 2000, 4000, 300, 200]
        .into_iter()
        .zip([89_000, 94_000, 99_000, 100_000, 102_000, 110_000, 115_000])
        .map(|(weight, price)| {
            let mut case = Weighted::single(&plan(), weight, price);
            case.path.points[0]
                .marks
                .insert("B".into(), mark(price * 2));
            case
        })
        .collect()
}

#[test]
fn seven_outcomes_match_the_hand_ledger_on_both_sides() {
    let cases = seven();
    let x = compare(&book(0, true), &plan(), &cases).unwrap();
    let pnl = |e: &Evaluation| e.outcomes.iter().map(|o| o.pnl).collect::<Vec<_>>();
    assert_eq!(pnl(&x.hold), [-22000, -12000, -2000, 0, 4000, 20000, 30000]);
    assert_eq!(
        pnl(&x.long),
        [-33100, -18100, -3100, -100, 5900, 29900, 44900]
    );
    assert_eq!(
        pnl(&x.short),
        [-11300, -6300, -1300, -300, 1700, 9700, 14700]
    );
    assert_eq!(
        x.hold.stats,
        Stats {
            expected_pnl: 1400,
            loss_bps: 3500,
            es95: 16000
        }
    );
    assert_eq!(
        x.long.stats,
        Stats {
            expected_pnl: 2000,
            loss_bps: 5500,
            es95: 24100
        }
    );
    assert_eq!(
        x.short.stats,
        Stats {
            expected_pnl: 400,
            loss_bps: 5500,
            es95: 8300
        }
    );
    assert_eq!((x.long.delta_es95, x.short.delta_es95), (8100, -7700));
    assert_eq!(x.short.limits.status(), Status::Allowed);
    assert_eq!(x.long.tail_bps, [200, 300, 0, 0, 0, 0, 0]);
    let mut reversed = cases;
    reversed.reverse();
    let y = compare(&book(0, true), &plan(), &reversed).unwrap();
    assert_eq!(
        (x.hold.stats, x.long.stats, x.short.stats),
        (y.hold.stats, y.long.stats, y.short.stats)
    );
}

#[test]
fn seven_outcomes_with_existing_long_flatten_and_reverse() {
    let p = book(1, true);
    let cases = seven();
    let x = compare(&p, &plan(), &cases).unwrap();
    assert_eq!(x.long, x.hold);
    assert_eq!(
        x.hold.stats,
        Stats {
            expected_pnl: 2100,
            loss_bps: 3500,
            es95: 24000
        }
    );
    assert_eq!(
        x.short.stats,
        Stats {
            expected_pnl: 200,
            loss_bps: 5500,
            es95: 8500
        }
    );
    assert_eq!(x.short.delta_es95, -15500);
    assert_eq!(
        x.short.transition,
        Transition {
            initial_lots: 1,
            delta_lots: -2,
            target_lots: -1,
            currency: "RUB".into(),
            turnover_minor: 200_000,
            fee_minor: 220,
            slippage_minor: 180,
            borrow_minor: 100,
        }
    );
    let flat = close(&p, &plan(), &cases).unwrap();
    assert_eq!(flat.transition.delta_lots, -1);
    assert_eq!(flat.transition.target_lots, 0);
    assert_eq!(
        flat.stats,
        Stats {
            expected_pnl: 1200,
            loss_bps: 5500,
            es95: 16200
        }
    );
    assert_eq!(flat.delta_es95, -7800);
    assert_eq!(p, book(1, true));
}

#[test]
fn seven_outcomes_with_existing_short_and_asymmetric_buy_charges() {
    let x = compare(&book(-1, true), &plan(), &seven()).unwrap();
    assert_eq!(x.short, x.hold);
    assert_eq!(
        x.hold.stats,
        Stats {
            expected_pnl: 600,
            loss_bps: 5500,
            es95: 8100
        }
    );
    assert_eq!(
        x.long.stats,
        Stats {
            expected_pnl: 1900,
            loss_bps: 5500,
            es95: 24200
        }
    );
    let t = x.long.transition;
    assert_eq!(
        (t.delta_lots, t.fee_minor, t.slippage_minor, t.borrow_minor),
        (2, 120, 80, 0)
    );
    assert_eq!(x.long.delta_es95, 16100);
}

#[test]
fn worst_five_percent_use_only_the_remaining_weight_of_the_second_case() {
    let cases = [
        Weighted::single(&plan(), 200, 90_000),
        Weighted::single(&plan(), 9800, 99_000),
    ];
    let x = compare(&book(0, false), &plan(), &cases).unwrap();
    assert_eq!(x.long.tail_bps, [200, 300]);
    assert_eq!(x.long.stats.es95, 4700);
    assert_eq!(x.short.tail_bps, [0, 500]);
    assert_eq!(x.short.stats.es95, -700);
}

#[test]
fn expensive_profitable_short_is_blocked_and_unknown_never_means_yes() {
    let mut q = plan();
    q.borrow_per_short_lot = 6_000;
    q.borrow_available = Some(false);
    let cases = [Weighted::single(&q, 10_000, 90_000)];
    let p = book(0, false);
    let x = compare(&p, &q, &cases).unwrap();
    assert_eq!(x.short.stats.expected_pnl, 3800);
    assert_eq!(x.short.limits.borrow, Status::Blocked);
    assert_eq!(x.short.limits.status(), Status::Blocked);
    assert_eq!(x.long.limits.status(), Status::Allowed);
    q.borrow_available = None;
    assert_eq!(
        compare(&p, &q, &cases).unwrap().short.limits.status(),
        Status::Unknown
    );
    q.max_lots = Some(0);
    assert_eq!(
        compare(&p, &q, &cases).unwrap().short.limits.status(),
        Status::Blocked
    );
    q.max_lots = None;
    assert_eq!(
        compare(&p, &q, &cases).unwrap().long.limits.status(),
        Status::Unknown
    );
    q.max_lots = Some(1);
    q.collateral_minor = None;
    assert_eq!(
        compare(&p, &q, &cases).unwrap().long.limits.status(),
        Status::Unknown
    );
    q.collateral_minor = Some(1_000_000);
    q.margin_bps = None;
    let x = compare(&p, &q, &cases).unwrap();
    assert_eq!(x.long.limits.status(), Status::Unknown);
    assert_eq!(x.long.limits.required_minor, None);
}

#[test]
fn gap_executes_at_first_observed_price_and_funding_is_checked_before_exit() {
    let mut q = plan();
    q.long_floor = Some(95_000);
    q.short_ceiling = Some(105_000);
    q.collateral_minor = Some(65_099);
    let p = book(0, false);
    let mut case = Weighted::single(&q, 10_000, 100_000);
    let points = &mut case.path.points;
    points.insert(
        0,
        Point {
            at: 120,
            marks: BTreeMap::from([("A".into(), mark(70_000))]),
            fx_ppm: BTreeMap::new(),
        },
    );
    let x = stress(&p, &q, &case.path).unwrap();
    let exit = x.long.outcome.exit.unwrap();
    assert_eq!(
        (
            exit.at,
            exit.price_minor,
            exit.close.fee_minor,
            exit.close.slippage_minor
        ),
        (120, 70_000, 110, 90)
    );
    assert_eq!(x.long.outcome.pnl, -30_300);
    assert_eq!(x.long.limits.required_minor, Some(65_100));
    assert_eq!(x.long.limits.status(), Status::Blocked);
    q.collateral_minor = Some(65_100);
    assert_eq!(
        stress(&p, &q, &case.path).unwrap().long.limits.status(),
        Status::Allowed
    );
    case.path.points[0].marks.insert("A".into(), mark(120_000));
    let x = compare(&p, &q, &[case]).unwrap();
    assert_eq!(x.short.stats.expected_pnl, -20_400);
    assert_eq!(x.short.limits.required_minor, Some(80_300));
    assert_eq!(x.short.limits.collateral, Status::Blocked);
    assert_eq!(x.long.stats.expected_pnl, -100);
}

#[test]
fn joint_stress_revalues_fx_cash_dividends_and_signed_short_liability() {
    let p: Portfolio = serde_json::from_str(include_str!("../fixtures/portfolio.json")).unwrap();
    let q = Plan {
        decision: p.available_at,
        due: p.available_at + 300,
        instrument: "DEMO.X".into(),
        lots: 2,
        borrow_per_short_lot: 10,
        ..Plan::default()
    };
    let mut path = Path {
        decision: q.decision,
        points: vec![Point {
            at: q.due,
            marks: BTreeMap::from([
                (
                    "DEMO.X".into(),
                    Mark {
                        price_minor: 300,
                        income_minor: 5,
                    },
                ),
                (
                    "DEMO.R".into(),
                    Mark {
                        price_minor: 1500,
                        income_minor: 10,
                    },
                ),
            ]),
            fx_ppm: BTreeMap::from([("USD".into(), 100_000_000)]),
        }],
    };
    let x = stress(&p, &q, &path).unwrap();
    // RUB 115100 + USD (5000 + 20*305) × 100 − 1020000.
    assert_eq!(x.hold.outcome.pnl, 205_100);
    assert_eq!(x.hold, x.long);
    // RUB 115100 + USD (5000 + 40*250 - 20 - 20 - 20*305) × 100 − 1020000.
    let usd_minor = 5_000 + 40 * 250 - 20 - 20 - 20 * 305;
    assert_eq!(usd_minor, 8_860);
    assert_eq!(x.short.outcome.pnl, 115_100 + usd_minor * 100 - 1_020_000);
    assert_eq!(x.short.outcome.pnl, -18_900);
    let probabilistic = compare(
        &p,
        &q,
        &[Weighted {
            weight_bps: 10_000,
            path: path.clone(),
            origin: None,
        }],
    )
    .unwrap();
    assert_eq!(probabilistic.short.stats.expected_pnl, x.short.outcome.pnl);
    path.points[0].fx_ppm.clear();
    assert_eq!(stress(&p, &q, &path), Err(Error::MissingMarketData));
}

#[test]
fn foreign_loss_and_margin_are_not_rounded_away() {
    let mut p: Portfolio =
        serde_json::from_str(include_str!("../fixtures/portfolio.json")).unwrap();
    p.balances[1].fx_ppm = Some(1);
    let q = Plan {
        decision: p.available_at,
        due: p.available_at + 300,
        instrument: "DEMO.X".into(),
        lots: 2,
        margin_bps: Some(5000),
        ..Plan::default()
    };
    let mut case = Weighted::single(&q, 10_000, 249);
    case.path.points[0]
        .marks
        .insert("DEMO.R".into(), mark(2000));
    case.path.points[0].fx_ppm.insert("USD".into(), 1);
    let x = compare(&p, &q, &[case]).unwrap();
    assert_eq!(x.hold.stats.expected_pnl, 0);
    assert_eq!(x.hold.stats.loss_bps, 10_000);
    assert_eq!(x.hold.limits.required_minor, Some(10_001));
}

#[test]
fn no_partial_totals_for_missing_late_or_incompatible_inputs() {
    let mut p = book(0, false);
    let mut q = plan();
    let mut cases = [Weighted::single(&q, 10_000, 100_000)];
    p.available_at = q.decision + 1;
    assert_eq!(
        compare(&p, &q, &cases),
        Err(Error::Portfolio(portfolio::Error::NotYetAvailable))
    );
    p.available_at = q.decision;
    p.balances[0].fx_ppm = None;
    assert!(matches!(
        compare(&p, &q, &cases),
        Err(Error::Portfolio(portfolio::Error::MissingRate(_)))
    ));
    p.balances[0].fx_ppm = Some(1_000_000);
    q.due += 1;
    assert_eq!(compare(&p, &q, &cases), Err(Error::IncompatiblePath));
    q.due -= 1;
    cases[0].path.decision -= 1;
    assert_eq!(compare(&p, &q, &cases), Err(Error::IncompatiblePath));
    cases[0].path.decision += 1;
    let duplicate = cases[0].path.points[0].clone();
    cases[0].path.points.push(duplicate);
    assert_eq!(compare(&p, &q, &cases), Err(Error::IncompatiblePath));
    cases[0].path.points.pop();
    cases[0].path.points[0].marks.clear();
    assert_eq!(compare(&p, &q, &cases), Err(Error::MissingMarketData));
}

#[test]
fn invalid_weights_and_costs_or_overflow_stop_the_calculation() {
    let p = book(0, false);
    let mut q = plan();
    for weight in [0, 9999, 10001] {
        assert_eq!(
            compare(&p, &q, &[Weighted::single(&q, weight, 99_999)]),
            Err(Error::Arithmetic(risk::Error::InvalidWeights))
        );
    }
    let cases = [Weighted::single(&q, 10_000, 100_000)];
    q.buy_slip_per_lot = -1;
    assert_eq!(compare(&p, &q, &cases), Err(Error::InvalidPlan));
    q.buy_slip_per_lot = i64::MAX;
    q.lots = 2;
    assert_eq!(
        compare(&p, &q, &cases),
        Err(Error::Arithmetic(risk::Error::Overflow))
    );
    q.buy_slip_per_lot = 0;
    q.lots = i64::MAX;
    assert_eq!(
        compare(&p, &q, &cases),
        Err(Error::Portfolio(portfolio::Error::Overflow))
    );
}

#[test]
fn historical_paths_use_joint_frozen_prices_and_only_available_facts(
) -> alladin::archive::Result<()> {
    historical_replay(false)
}

#[test]
fn secondary_calendar_must_cover_the_forecast_too() -> alladin::archive::Result<()> {
    historical_replay(true)
}

fn historical_replay(missing_future_window: bool) -> alladin::archive::Result<()> {
    use alladin::{
        archive::market::*,
        episodes::{Manual, Settings},
        research::{Protocol, HORIZON},
    };
    let mut m = Market::open(":memory:")?;
    let p = Protocol {
        key: "A".into(),
        settings: Settings {
            automatic: false,
            periods: vec![],
            manual: vec![Manual {
                id: "support".into(),
                revision: 1,
                entered: 0,
                low: 99,
                high: 100,
            }],
            ..Settings::default()
        },
        calibration: 60 * 86400,
        holdout: 90 * 86400,
        end: 120 * 86400,
    };
    let spec = |k: &str| Series {
        source: "SIM".into(),
        venue: "OFFLINE".into(),
        instrument: k.into(),
        mode: "REG".into(),
        period_seconds: 300,
        currency: "RUB".into(),
        calendar: "UTC".into(),
        adjustment: Adjustment::Raw,
    };
    let cal = Revision {
        rev: 1,
        confirmed: Some(0),
        received: 0,
        data: (0..60)
            .map(|i| Window {
                start: i * 300,
                end: (i + 1) * 300,
                tick_micros: 1,
                units_per_base: 1,
            })
            .collect::<Vec<_>>(),
    };
    let bars = |last: i64| {
        cal.data[..37]
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let px = match i {
                    0..=11 => 180,
                    12..=23 => 150,
                    36 => last,
                    _ => 100,
                };
                Revision {
                    rev: 1,
                    confirmed: Some(w.end),
                    received: w.end,
                    data: Candle {
                        start: w.start,
                        end: w.end,
                        quote: Some(Quote {
                            ohlc: [px; 4],
                            volume: 1,
                        }),
                    },
                }
            })
            .collect::<Vec<_>>()
    };
    let mut a = bars(90);
    let b = bars(110);
    let book = book(0, true);
    let contact = m.sync(
        7500,
        &[Packet {
            key: "A",
            series: &spec("A"),
            calendar: Some(&cal),
            observations: &a[..25],
        }],
    )?;
    m.research(&p, contact)?;
    assert!(history(&m, &p, contact, &book).is_err());
    let mut b_cal = cal.clone();
    if missing_future_window {
        b_cal.data.remove(38);
    }
    let fact = m.sync(
        11100,
        &[
            Packet {
                key: "A",
                series: &spec("A"),
                calendar: None,
                observations: &a[25..],
            },
            Packet {
                key: "B",
                series: &spec("B"),
                calendar: Some(&b_cal),
                observations: &b,
            },
        ],
    )?;
    m.research(&p, fact)?;
    if missing_future_window {
        assert!(
            history(&m, &p, fact, &book).is_err(),
            "B is closed at the second projected price"
        );
        return Ok(());
    }
    let frozen = history(&m, &p, fact, &book)?;
    assert_eq!(frozen.len(), 1);
    assert_eq!(frozen[0].origin.unwrap().fact_batch, fact);
    assert_eq!(frozen[0].path.points.len(), HORIZON);
    let plan = Plan {
        batch: Some(fact),
        decision: 11100,
        due: 14700,
        ..plan()
    };
    let result = compare(&book, &plan, &frozen).unwrap();
    assert_eq!(result.hold.stats.expected_pnl, 20_000);
    assert_eq!(result.long.stats.expected_pnl, 9_900);
    assert_eq!(result.short.stats.expected_pnl, 29_700);
    // В ту же секунду поставщик изменил последнее закрытие с 90 на 130.
    a[36].rev = 2;
    a[36].data.quote.as_mut().unwrap().ohlc = [130; 4];
    let edited = m.sync(
        11100,
        &[Packet {
            key: "A",
            series: &spec("A"),
            calendar: None,
            observations: &a[36..],
        }],
    )?;
    m.research(&p, edited)?;
    let after = history(&m, &p, edited, &book)?;
    assert_eq!(after[0].path, frozen[0].path);
    assert!(
        matches!(compare(&book, &plan, &after), Err(Error::IncompatiblePath)),
        "same UTC second cannot substitute for the decision batch"
    );
    assert_eq!(history(&m, &p, fact, &book)?, frozen);
    assert!(history(&m, &p, contact, &book).is_err());
    let mut revised = book.clone();
    revised.revision += 1;
    assert_eq!(
        compare(&revised, &plan, &frozen),
        Err(Error::IncompatiblePath)
    );
    let mut repeated = frozen[0].clone();
    repeated.weight_bps = 5000;
    assert_eq!(
        compare(&book, &plan, &[repeated.clone(), repeated]),
        Err(Error::IncompatiblePath)
    );
    Ok(())
}
