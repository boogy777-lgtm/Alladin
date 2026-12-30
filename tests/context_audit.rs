//! Независимые контрольные примеры P6. Время в секундах UTC, шаг цены 10⁻⁶.
use alladin::archive::{market::*, Result};
use alladin::context::{Journal, Phase, Profile, Quality};
use serde_json::json;

fn profile() -> Profile {
    Profile {
        primary: "X".into(),
        external: "Y".into(),
        source: "E".into(),
        max_age: 10,
        lag: 0,
    }
}

// Последняя свеча после дробления 4:1. По 10 базовых единиц в секунду.
fn load(market: &mut Market, key: &str, prices: [i64; 6], rev: i64) -> Result<i64> {
    let series = Series {
        source: "SIM".into(),
        venue: "TEST".into(),
        instrument: key.into(),
        mode: "REG".into(),
        period_seconds: 1,
        currency: "RUB".into(),
        calendar: "UTC".into(),
        adjustment: Adjustment::ForwardSplit,
    };
    let calendar = Calendar {
        rev: 1,
        confirmed: Some(0),
        received: 0,
        data: (0..6)
            .map(|start| Window {
                start,
                end: start + 1,
                tick_micros: 1,
                units_per_base: if start == 5 { 4 } else { 1 },
            })
            .collect(),
    };
    let rows: Vec<_> = calendar
        .data
        .iter()
        .zip(prices)
        .map(|(w, p)| Revision {
            rev,
            confirmed: Some(w.end),
            received: if rev == 1 { w.end } else { 6 },
            data: Candle {
                start: w.start,
                end: w.end,
                quote: Some(Quote {
                    ohlc: [p / w.units_per_base; 4],
                    volume: 10 * w.units_per_base,
                }),
            },
        })
        .collect();
    market.sync(
        6,
        &[Packet {
            key,
            series: &series,
            calendar: Some(&calendar),
            observations: &rows,
        }],
    )
}

#[test]
fn split_does_not_create_a_volume_shock_or_change_the_sign_of_a_link() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let j = Journal::default();
    // Последовательности доходностей (+½, −½, …) и (−½, +½, …).
    load(&mut m, "X", [128, 192, 96, 144, 72, 108], 1)?;
    let cut = load(&mut m, "Y", [256, 128, 192, 96, 144, 72], 1)?;
    let first = j.evaluate(&m, cut, 0, &profile())?;
    for f in [&first.r05, &first.meta] {
        let volume = &f.value.as_ref().unwrap().volume;
        assert_eq!(
            (volume.current, volume.baseline, volume.phase),
            (10.0, 10.0, Phase::Normal)
        );
    }
    let link = first.r08.value.as_ref().unwrap();
    assert_eq!(
        (link.previous, link.correlation, link.stable),
        (-1.0, -1.0, true)
    );
    // На том же времени решения пришло исправление. Дисперсия Y теперь нулевая.
    let corrected = load(&mut m, "Y", [256; 6], 2)?;
    let absent = j.evaluate(&m, corrected, 0, &profile())?.r08;
    assert_eq!((absent.quality, absent.value), (Quality::Undefined, None));
    assert_eq!(first, j.evaluate(&m, cut, 0, &profile())?);
    Ok(())
}

#[test]
fn a_future_retry_in_the_same_packet_cannot_hide_early_news() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let batch = load(&mut m, "X", [100; 6], 1)?;
    let news = |received| {
        json!({"source":"E","id":"report","rev":1,"published":5,"received":received,
                        "data":{"News":{"actual":1,"expected":2,"until":120}}})
    };
    for times in [[50, 6], [6, 50]] {
        let mut j = Journal::default();
        let cut = j.import_json(&serde_json::to_string(&times.map(news))?)?;
        let rows = j.evaluate(&m, batch, cut, &profile())?.r09;
        assert_eq!(rows.known, Some(6));
        let values = rows.value.unwrap();
        assert_eq!(values.len(), 1);
        assert_eq!((values[0].received, values[0].surprise), (6, Some(-1)));
    }
    Ok(())
}

#[test]
fn an_ambiguous_previous_contract_cannot_establish_a_roll() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let batch = load(&mut m, "X", [100; 6], 1)?;
    let contract = |id: &str, t| {
        json!({"source":"E","id":id,"rev":1,"published":t,"received":t,
                       "data":{"Future":{"contract":id,"price":100,"spot":99,"expires":60}}})
    };
    let mut j = Journal::default();
    let cut =
        j.import_json(&json!([contract("A", 4), contract("B", 4), contract("C", 6)]).to_string())?;
    let f = j.evaluate(&m, batch, cut, &profile())?.r06;
    assert_eq!((f.quality, f.value), (Quality::Undefined, None));
    Ok(())
}

#[test]
fn conflicting_feed_status_at_the_same_instant_never_enables_publication() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let batch = load(&mut m, "X", [100; 6], 1)?;
    let status = |id: &str, online| {
        json!({"source":"E","id":id,"rev":1,"published":5,"received":6,
                    "data":{"Status":{"online":online}}})
    };
    for online in [false, true] {
        let mut j = Journal::default();
        let cut = j.import_json(
            &json!([
                status("A", online), status("B", !online),
                {"source":"E","id":"report","rev":1,"published":1,"received":1,
                 "data":{"Calendar":{"kind":"Earnings","start":6,"end":10,"release":"report"}}},
                {"source":"E","id":"report","rev":1,"published":6,"received":6,
                 "data":{"News":{"actual":5,"expected":2,"until":10}}},
                {"source":"E","id":"f","rev":1,"published":6,"received":6,
                 "data":{"Future":{"contract":"A","price":100,"spot":99,"expires":60}}}
            ])
            .to_string(),
        )?;
        let s = j.evaluate(&m, batch, cut, &profile())?;
        assert_eq!(
            [s.r06.quality, s.r07.quality, s.r09.quality],
            [Quality::Offline; 3]
        );
        assert_eq!(s.r05.quality, Quality::Ready);
    }
    Ok(())
}

#[test]
fn the_unpaired_external_close_changes_meta_but_not_the_lagged_factor() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let j = Journal::default();
    let p = Profile {
        lag: 1,
        ..profile()
    };
    load(&mut m, "X", [128, 192, 96, 144, 72, 108], 1)?;
    let cut = load(&mut m, "Y", [384, 192, 288, 144, 216, 108], 1)?;
    // Добавляем седьмое окно в обоих календарях. Цена Y пока неизвестна.
    let x = m.replay("X", cut)?;
    let y = m.replay("Y", cut)?;
    let mut cal = x.calendar;
    cal.rev = 2;
    cal.received = 7;
    cal.data.push(Window {
        start: 6,
        end: 7,
        tick_micros: 1,
        units_per_base: 1,
    });
    let quote = |close| Revision {
        rev: 1,
        confirmed: Some(7),
        received: 7,
        data: Candle {
            start: 6,
            end: 7,
            quote: Some(Quote {
                ohlc: [close; 4],
                volume: 1,
            }),
        },
    };
    let gap = m.sync(
        7,
        &[
            Packet {
                key: "X",
                series: &x.series,
                calendar: Some(&cal),
                observations: &[quote(54)],
            },
            Packet {
                key: "Y",
                series: &y.series,
                calendar: Some(&cal),
                observations: &[],
            },
        ],
    )?;
    let before = j.evaluate(&m, gap, 0, &p)?;
    assert_eq!(before.meta.quality, Quality::Gap);
    assert_eq!(before.r08.value.as_ref().unwrap().correlation, 1.0);
    let next = m.sync(
        7,
        &[Packet {
            key: "Y",
            series: &y.series,
            calendar: None,
            observations: &[quote(1_000_000)],
        }],
    )?;
    let after = j.evaluate(&m, next, 0, &p)?;
    assert_eq!(after.meta.quality, Quality::Ready);
    assert_eq!(after.r08, before.r08);
    assert_eq!(j.evaluate(&m, gap, 0, &p)?, before);
    Ok(())
}

#[test]
fn zero_correlation_has_no_direction_to_confirm() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let j = Journal::default();
    load(&mut m, "X", [4, 8, 8, 16, 16, 32], 1)?;
    // В первом окне приращения [1,0,1,0] и [1,1,0,0] ортогональны после центрирования.
    let first = load(&mut m, "Y", [4, 8, 16, 16, 16, 36], 1)?;
    let link = j.evaluate(&m, first, 0, &profile())?.r08.value.unwrap();
    assert_eq!(link.previous, 0.0);
    assert!(link.correlation > 0.0 && link.correlation < 0.2);
    assert!(!link.stable);
    let revised = load(&mut m, "Y", [4, 8, 16, 16, 16, 32], 2)?;
    let flat = j.evaluate(&m, revised, 0, &profile())?.r08.value.unwrap();
    assert_eq!(
        (flat.previous, flat.correlation, flat.stable),
        (0.0, 0.0, false)
    );
    assert_eq!(j.evaluate(&m, first, 0, &profile())?.r08.value, Some(link));
    Ok(())
}
