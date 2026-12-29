use alladin::portfolio::{Balance, Error, Portfolio, Position};

const SAMPLE: &str = include_str!("../fixtures/portfolio.json");
const AT: i64 = 1_796_119_260;
const X: &str = "DEMO.X";

fn sample() -> Portfolio {
    serde_json::from_str(SAMPLE).unwrap()
}

#[test]
fn manual_input_matches_local_import() {
    let manual = Portfolio {
        schema: 1,
        revision: 1,
        observed_at: AT - 60,
        available_at: AT,
        base: "RUB".into(),
        balances: vec![
            Balance {
                currency: "RUB".into(),
                cash_minor: 100_000,
                fx_ppm: Some(1_000_000),
                positions: vec![Position {
                    instrument: "DEMO.R".into(),
                    lots: 1,
                    units_per_lot: 10,
                    price_minor: Some(2000),
                    buy_fee_per_lot_minor: 100,
                    sell_fee_per_lot_minor: 100,
                }],
            },
            Balance {
                currency: "USD".into(),
                cash_minor: 5000,
                fx_ppm: Some(90_000_000),
                positions: vec![Position {
                    instrument: X.into(),
                    lots: 2,
                    units_per_lot: 10,
                    price_minor: Some(250),
                    buy_fee_per_lot_minor: 3,
                    sell_fee_per_lot_minor: 5,
                }],
            },
        ],
    };
    assert_eq!(manual, sample());
    // 1 000 ₽ + 200 ₽ + (50 $ + 50 $) × 90 ₽/$.
    assert_eq!(manual.value_at(AT), Ok(1_020_000));
}

#[test]
fn hold_exit_and_reversal_reconcile_cash_and_positions() {
    let p = sample();
    // Цель, объём сделки, оборот, расходы, остаток USD, позиция USD, итог RUB.
    for (target, delta, gross, fee, cash, value, total) in [
        (2, 0, 0, 0, 5000, 5000, 1_020_000),
        (0, -2, 5000, 10, 9990, 0, 1_019_100),
        (-2, -4, 10000, 20, 14980, -5000, 1_018_200),
    ] {
        let v = p.preview_at(AT, X, target).unwrap();
        assert_eq!(v.base_before_minor, 1_020_000);
        assert_eq!(v.currency, "USD");
        assert_eq!((v.delta_lots, v.delta_units), (delta, delta * 10));
        assert_eq!((v.turnover_minor, v.fee_minor), (gross, fee));
        assert_eq!(v.after.balances[0], p.balances[0]);
        let usd = &v.after.balances[1];
        assert_eq!(usd.cash_minor, cash);
        assert_eq!(usd.positions[0].lots, target);
        assert_eq!(usd.positions[0].value_minor(), Ok(value));
        assert_eq!(v.base_after_minor, total);
        assert_eq!(v.after.value_at(AT), Ok(total));
    }
    assert_eq!(p, sample());
}

#[test]
fn two_legs_match_direct_reversal_and_cover_uses_buy_tariff() {
    let p = sample();
    let flat = p.preview_at(AT, X, 0).unwrap().after;
    let short = p.preview_at(AT, X, -2).unwrap().after;
    assert_eq!(flat.preview_at(AT, X, -2).unwrap().after, short);
    let buy = short.preview_at(AT, X, 2).unwrap();
    assert_eq!(
        (buy.delta_lots, buy.delta_units, buy.fee_minor),
        (4, 40, 12)
    );
    assert_eq!(buy.after.balances[1].cash_minor, 4968);
    assert_eq!(buy.base_after_minor, 1_017_120);
}

#[test]
fn unavailable_inputs_never_give_partial_totals() {
    let mut p = sample();
    assert_eq!(p.preview_at(AT - 1, X, 0), Err(Error::NotYetAvailable));
    assert_eq!(
        p.preview_at(AT, "UNKNOWN", 0),
        Err(Error::UnknownInstrument("UNKNOWN".into()))
    );
    p.balances[1].fx_ppm = None;
    assert_eq!(
        p.preview_at(AT, "DEMO.R", 0),
        Err(Error::MissingRate("USD".into()))
    );
    p.balances[1].fx_ppm = Some(90_000_000);
    p.balances[0].positions[0].price_minor = None;
    assert_eq!(
        p.preview_at(AT, X, -2),
        Err(Error::MissingPrice("DEMO.R".into()))
    );
}

#[test]
fn import_rejects_unknown_fields_omissions_and_fractional_lots() {
    for data in [
        SAMPLE.replace("\"schema\"", "\"scheme\""),
        SAMPLE.replace("\"revision\": 1,", "\"revision\": 1, \"revision\": 2,"),
        SAMPLE.replace("\"lots\": 2", "\"lots\": 2.5"),
        SAMPLE.replace("\"buy_fee_per_lot_minor\": 3,", ""),
    ] {
        assert!(serde_json::from_str::<Portfolio>(&data).is_err());
    }
}

#[test]
fn invalid_units_costs_rates_and_duplicate_keys_are_rejected() {
    for corrupt in [
        (|p: &mut Portfolio| p.schema = 2) as fn(&mut Portfolio),
        |p| p.revision = 0,
        |p| p.observed_at = AT + 1,
        |p| p.base = "EUR".into(),
        |p| p.balances[1].currency = "usd".into(),
        |p| p.balances[0].fx_ppm = Some(2_000_000),
        |p| p.balances[1].fx_ppm = Some(0),
        |p| p.balances.push(p.balances[0].clone()),
        |p| p.balances[0].positions[0].instrument = X.into(),
        |p| p.balances[1].positions[0].units_per_lot = 0,
        |p| p.balances[1].positions[0].price_minor = Some(0),
        |p| p.balances[1].positions[0].sell_fee_per_lot_minor = -1,
        |p| p.balances[1].positions[0].buy_fee_per_lot_minor = -1,
    ] {
        let mut p = sample();
        corrupt(&mut p);
        assert!(p.preview_at(AT, X, -2).is_err());
    }
}

#[test]
fn fractions_sum_before_rounding_half_away_from_zero() {
    let mut p = sample();
    p.balances[0].cash_minor = -20_000;
    p.balances[1].positions.clear();
    p.balances[1].fx_ppm = Some(250_000);
    p.balances.push(Balance {
        currency: "EUR".into(),
        ..p.balances[1].clone()
    });
    for sign in [1, -1] {
        p.balances[1].cash_minor = sign;
        p.balances[2].cash_minor = sign;
        assert_eq!(p.value_at(AT), Ok(sign));
    }
}

#[test]
fn overflow_is_an_error_for_both_valuation_and_transition() {
    let mut p = sample();
    for target in [i64::MAX, i64::MIN] {
        assert_eq!(p.preview_at(AT, X, target), Err(Error::Overflow));
    }
    p.balances[1].positions[0].sell_fee_per_lot_minor = i64::MAX;
    assert_eq!(p.preview_at(AT, X, 0), Err(Error::Overflow));
    p.balances[1].cash_minor = i64::MAX;
    assert_eq!(p.value_at(AT), Err(Error::Overflow));
}
