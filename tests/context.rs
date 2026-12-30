use alladin::archive::{market::*, Result};
use alladin::context::{CalendarKind, Journal, Phase, Profile, Quality, Snapshot};
use serde_json::{json, Value};

const EVENTS: &str = include_str!("../fixtures/context.json");

fn profile() -> Profile {
    Profile {
        primary: "A".into(),
        external: "B".into(),
        source: "SIM".into(),
        max_age: 80,
        lag: 0,
    }
}

fn series(name: &str) -> Series {
    Series {
        source: "DEMO".into(),
        venue: "X".into(),
        instrument: name.into(),
        mode: "REG".into(),
        period_seconds: 60,
        currency: "RUB".into(),
        calendar: "UTC".into(),
        adjustment: Adjustment::Raw,
    }
}

fn calendar() -> Calendar {
    Calendar {
        rev: 1,
        confirmed: Some(0),
        received: 0,
        data: (0..16)
            .map(|i| Window {
                start: i * 60,
                end: i * 60 + 60,
                tick_micros: 1,
                units_per_base: 1,
            })
            .collect(),
    }
}

fn quotes(external: bool) -> Vec<Revision<Candle>> {
    calendar()
        .data
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let i = i as i64;
            let j = i + i64::from(external);
            let close = 1_000 + j * j;
            let d = if i == 5 {
                6
            } else if i == 9 {
                5
            } else {
                1
            };
            Revision {
                rev: 1,
                confirmed: Some(w.end),
                received: w.end,
                data: Candle {
                    start: w.start,
                    end: w.end,
                    quote: Some(Quote {
                        ohlc: [close + d, close + d, close - d, close],
                        volume: 60 * d,
                    }),
                },
            }
        })
        .collect()
}

fn sync(
    m: &mut Market,
    decision: i64,
    a: &[Revision<Candle>],
    b: &[Revision<Candle>],
) -> Result<i64> {
    let packet = |key, series, calendar, observations| Packet {
        key,
        series,
        calendar: Some(calendar),
        observations,
    };
    m.sync(
        decision,
        &[
            packet("A", &series("A"), &calendar(), a),
            packet("B", &series("B"), &calendar(), b),
        ],
    )
}

fn price_quality(s: &Snapshot, expected: Quality) {
    for q in [s.r05.quality, s.meta.quality, s.r08.quality] {
        assert_eq!(q, expected);
    }
    if expected != Quality::Ready {
        assert!(s.r05.value.is_none() && s.r08.value.is_none() && s.meta.value.is_none());
    }
}

fn event_quality(s: &Snapshot, expected: Quality) {
    for q in [s.r06.quality, s.r07.quality, s.r09.quality] {
        assert_eq!(q, expected);
    }
    if expected != Quality::Ready {
        assert!(s.r06.value.is_none() && s.r07.value.is_none() && s.r09.value.is_none());
    }
}

#[test]
fn shock_recovery_lag_gap_and_correction_preserve_earlier_results() -> Result<()> {
    let (a, b) = (quotes(false), quotes(true));
    let mut m = Market::open(":memory:")?;
    let j = Journal::default();
    let p = profile();
    let eval = |m: &Market, batch| j.evaluate(m, batch, 0, &p);
    let initial = sync(&mut m, 300, &a[..5], &b[..5])?;
    price_quality(&eval(&m, initial)?, Quality::Warmup);
    let first = sync(&mut m, 360, &a[5..6], &b[5..6])?;
    let original = eval(&m, first)?;
    price_quality(&original, Quality::Ready);
    for f in [&original.r05, &original.meta] {
        let v = f.value.as_ref().unwrap();
        assert_eq!((v.volume.current, v.volume.baseline), (6.0, 1.0));
        assert!(v.falling);
        for x in [&v.volume, &v.speed, &v.volatility] {
            assert_eq!(x.phase, Phase::Shock);
        }
    }
    assert_eq!(sync(&mut m, 360, &a[5..6], &b[5..6])?, first);
    assert_eq!(eval(&m, first)?, original);

    // Свечи 7 ещё нет. Последняя доступная цена не заменяет её.
    let mut withdrawn = a[6].clone();
    withdrawn.data.quote = None;
    withdrawn.rev = 2;
    let gap = sync(&mut m, 420, &[withdrawn], &[])?;
    price_quality(&eval(&m, gap)?, Quality::Gap);
    let mut restored = a[6].clone();
    restored.rev = 3;
    restored.received = 421;
    let renewed = sync(&mut m, 421, &[restored], &b[6..7])?;
    let replay = eval(&m, renewed)?;
    price_quality(&replay, Quality::Ready);
    assert_eq!(
        replay.r05.value.as_ref().unwrap().speed.phase,
        Phase::Recovery
    );
    assert_eq!(
        replay.meta.value.as_ref().unwrap().volume.phase,
        Phase::Recovery
    );
    let link = j
        .evaluate(
            &m,
            renewed,
            0,
            &Profile {
                lag: 60,
                ..p.clone()
            },
        )?
        .r08
        .value
        .unwrap();
    assert_eq!(link.pairs, 4);
    assert!(
        (link.correlation - 1.0).abs() < 1e-14
            && (link.previous - 1.0).abs() < 1e-14
            && link.stable
    );
    assert_eq!(
        j.evaluate(
            &m,
            renewed,
            0,
            &Profile {
                lag: 1,
                ..p.clone()
            }
        )?
        .r08
        .quality,
        Quality::Unaligned
    );
    assert!(j
        .evaluate(
            &m,
            renewed,
            0,
            &Profile {
                lag: -60,
                ..p.clone()
            }
        )
        .is_err());

    // Позднее исправление внутри окна, затем выход этой свечи за левую границу.
    let late = |mut x: Revision<Candle>| {
        x.rev = 2;
        x.received = 422;
        x.data.quote.as_mut().unwrap().volume = 900;
        x
    };
    let changed = sync(&mut m, 422, &[late(a[3].clone())], &[late(b[3].clone())])?;
    price_quality(&eval(&m, changed)?, Quality::Delayed);
    let next = sync(&mut m, 600, &a[7..10], &b[7..10])?;
    let now = eval(&m, next)?;
    price_quality(&now, Quality::Ready);
    assert_eq!(now.r05.value.unwrap().speed.phase, Phase::Warning);
    assert_eq!(eval(&m, first)?, original);
    assert_eq!(eval(&m, renewed)?, replay);
    Ok(())
}

#[test]
fn local_schedule_release_expiry_and_roll_obey_both_clocks() -> Result<()> {
    let (a, b) = (quotes(false), quotes(true));
    let mut m = Market::open(":memory:")?;
    let mut j = Journal::default();
    let cut = j.import_json(EVENTS)?;
    let p = profile();
    let first = sync(&mut m, 360, &a[..6], &b[..6])?;
    let early = j.evaluate(&m, first, cut, &p)?;
    let future = early.r06.value.as_ref().unwrap();
    assert_eq!(
        (future.seconds_left, future.basis, future.open_interest),
        (60, 10_000, Some(700))
    );
    assert!(future.rolled_from.is_none());
    let windows = early.r07.value.as_ref().unwrap();
    assert!(windows
        .iter()
        .any(|w| w.kind == CalendarKind::Holiday && !w.active));
    assert!(windows
        .iter()
        .any(|w| w.active && w.release.as_deref() == Some("report")));
    assert_eq!(early.r09.quality, Quality::Missing);
    let expiry = sync(&mut m, 420, &a[6..7], &b[6..7])?;
    let expired = j.evaluate(&m, expiry, cut, &p)?;
    assert_eq!(expired.r06.quality, Quality::Expired);
    assert_eq!(expired.r09.value.unwrap()[0].surprise, Some(10));
    let next = sync(&mut m, 480, &a[7..8], &b[7..8])?;
    let active = j.evaluate(&m, next, cut, &p)?;
    let new = active.r06.value.unwrap();
    assert_eq!(new.contract, "DEMO-06");
    assert_eq!(new.rolled_from.as_deref(), Some("DEMO-03"));
    assert_eq!((new.basis, new.option_volume), (-10_000, Some(43)));

    let mut changed: Vec<Value> = serde_json::from_str(EVENTS)?;
    changed[4]["data"]["News"]["actual"] = json!(999);
    changed[5]["data"]["Future"]["price"] = json!(700);
    // Полученная позже редакция расписания также не должна просочиться назад.
    let revised = json!({"source":"SIM","id":"report","rev":2,"published":390,"received":400,
        "data":{"Calendar":{"kind":"Earnings","start":600,"end":660}}});
    changed.push(revised);
    let mut other = Journal::default();
    other.import_json(&serde_json::to_string(&changed)?)?;
    assert_eq!(other.evaluate(&m, first, cut, &p)?, early);
    assert_ne!(other.evaluate(&m, expiry, cut, &p)?.r07, expired.r07);
    let end = sync(&mut m, 540, &a[8..9], &b[8..9])?;
    let last = j.evaluate(&m, end, cut, &p)?;
    assert_eq!(last.r09.quality, Quality::Expired);
    assert_eq!(last.r06.quality, Quality::Stale);
    Ok(())
}

#[test]
fn event_failure_delay_duplicate_and_revision_are_atomic() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let batch = sync(&mut m, 420, &quotes(false)[..7], &quotes(true)[..7])?;
    let mut j = Journal::default();
    let p = profile();
    let eval = |j: &Journal, c| j.evaluate(&m, batch, c, &p);
    let events = |rev, published, received, price| {
        json!([
            {"source":"SIM","id":"F","rev":rev,"published":published,"received":received,
                "data":{"Future":{"contract":"DEMO","price":price,"spot":100,"expires":700}}},
            {"source":"SIM","id":"C","rev":rev,"published":published,"received":received,
                "data":{"Calendar":{"kind":"Rebalance","start":420,"end":540}}},
            {"source":"SIM","id":"N","rev":rev,"published":published,"received":received,
                "data":{"News":{"actual":price,"until":700}}}
        ])
        .to_string()
    };
    let delayed = j.import_json(&events(1, 300, 390, 110))?;
    event_quality(&eval(&j, delayed)?, Quality::Delayed);
    let normal = events(2, 400, 405, 115);
    let visible = j.import_json(&normal)?;
    let snapshot = eval(&j, visible)?;
    event_quality(&snapshot, Quality::Ready);
    assert_eq!(snapshot.r09.value.as_ref().unwrap()[0].surprise, None);
    assert_eq!(j.import_json(&events(2, 400, 410, 115))?, visible);
    assert_eq!(snapshot, eval(&j, visible)?);
    let status = |rev, online| {
        json!([{"source":"SIM","id":"feed","rev":rev,"published":405+rev,
        "received":405+rev,"data":{"Status":{"online":online}}}])
        .to_string()
    };
    let offline = j.import_json(&status(1, false))?;
    event_quality(&eval(&j, offline)?, Quality::Offline);
    let back = j.import_json(&status(2, true))?;
    let restored = eval(&j, back)?;
    event_quality(&restored, Quality::Ready);
    assert_eq!(restored.r09.known, Some(407));
    let mut bad: Vec<Value> = serde_json::from_str(&events(3, 410, 410, 120))?;
    bad.push(serde_json::from_str::<Value>(&events(2, 400, 405, 117))?[0].clone());
    assert!(j.import_json(&serde_json::to_string(&bad)?).is_err());
    assert!(j.import_json(&events(3, 420, 419, 121)).is_err());
    assert!(eval(&j, back + 1).is_err());
    let corrected = j.import_json(&events(3, 415, 417, 123))?;
    assert_eq!(eval(&j, corrected)?.r06.value.unwrap().basis, 23);
    assert_eq!(eval(&j, visible)?, snapshot);
    Ok(())
}

#[test]
fn full_and_partitioned_imports_match_even_with_missing_external_source() -> Result<()> {
    let (a, b) = (quotes(false), quotes(true));
    let p = profile();
    let mut m = Market::open(":memory:")?;
    let mut j = Journal::default();
    let c = j.import_json(EVENTS)?;
    let batch = m.sync(
        480,
        &[Packet {
            key: "A",
            series: &series("A"),
            calendar: Some(&calendar()),
            observations: &a[..8],
        }],
    )?;
    let alone = j.evaluate(&m, batch, c, &p)?;
    assert_eq!(alone.r05.quality, Quality::Ready);
    assert_eq!(
        (alone.meta.quality, alone.r08.quality),
        (Quality::Missing, Quality::Missing)
    );
    let both = sync(&mut m, 480, &a[..8], &b[..8])?;
    let expected = j.evaluate(&m, both, c, &p)?;
    assert_eq!(j.evaluate(&m, batch, c, &p)?, alone);
    let rows: Vec<Value> = serde_json::from_str(EVENTS)?;
    for size in [1, 2, 3, 8] {
        let mut db = Market::open(":memory:")?;
        let mut journal = Journal::default();
        let mut id = 0;
        for chunk in rows.chunks(size) {
            id = journal.import_json(&serde_json::to_string(chunk)?)?;
        }
        let mut cut = 0;
        for (x, y) in a[..8].chunks(size).zip(b[..8].chunks(size)) {
            cut = sync(&mut db, x.last().unwrap().received, x, y)?;
            journal.evaluate(&db, cut, id, &p)?;
        }
        let mut s = journal.evaluate(&db, cut, id, &p)?;
        // Номера пакетов принадлежат конкретной поставке.
        (s.batch, s.cut) = (both, c);
        assert_eq!(s, expected);
    }
    Ok(())
}

#[test]
fn replacing_future_prices_and_the_calendar_cannot_change_a_published_cut() -> Result<()> {
    let j = Journal::default();
    let p = profile();
    let mut early = None;
    let mut later = Vec::new();
    for delta in [0, 1000] {
        let mut m = Market::open(":memory:")?;
        let (a, mut b) = (quotes(false), quotes(true));
        let first = sync(&mut m, 360, &a[..6], &b[..6])?;
        let saved = j.evaluate(&m, first, 0, &p)?;
        assert_eq!(early.get_or_insert(saved.clone()), &saved);
        b[6].data.quote.as_mut().unwrap().ohlc = [1000 + delta; 4];
        let mut next = calendar();
        next.rev = 2;
        next.confirmed = Some(390);
        next.received = 420;
        if delta != 0 {
            next.data.pop();
        }
        let cut = m.sync(
            420,
            &[
                Packet {
                    key: "A",
                    series: &series("A"),
                    calendar: None,
                    observations: &a[6..7],
                },
                Packet {
                    key: "B",
                    series: &series("B"),
                    calendar: Some(&next),
                    observations: &b[6..7],
                },
            ],
        )?;
        assert_eq!(saved, j.evaluate(&m, m.as_of(360)?.unwrap(), 0, &p)?);
        later.push(j.evaluate(&m, cut, 0, &p)?.r08);
    }
    assert_ne!(later[0], later[1]);

    let mut m = Market::open(":memory:")?;
    let stale = sync(&mut m, 1041, &quotes(false), &quotes(true))?;
    price_quality(&j.evaluate(&m, stale, 0, &p)?, Quality::Stale);
    Ok(())
}

#[test]
fn events_keep_the_archive_clock_when_both_price_sources_are_missing() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let t = sync(&mut m, 480, &quotes(false)[..8], &quotes(true)[..8])?;
    let mut j = Journal::default();
    let cut = j.import_json(EVENTS)?;
    let p = Profile {
        primary: "offline-primary".into(),
        external: "offline-external".into(),
        ..profile()
    };
    let s = j.evaluate(&m, t, cut, &p)?;
    price_quality(&s, Quality::Missing);
    event_quality(&s, Quality::Ready);
    assert_eq!(s.decision, 480);
    assert_eq!(s.r06.value.unwrap().received, 430);
    assert_eq!(s.r09.value.unwrap()[0].received, 375);
    assert!(j.evaluate(&m, t + 1, cut, &p).is_err());
    Ok(())
}

#[test]
fn the_same_cut_drives_p5_and_p6_after_a_late_price_and_news_revision() -> Result<()> {
    use alladin::{
        analysis::Reaction,
        episodes::{Manual, Settings},
        frames::Frame,
    };
    let (a, b) = (quotes(false), quotes(true));
    let mut m = Market::open(":memory:")?;
    let mut journal = Journal::default();
    let events = journal.import_json(EVENTS)?;
    let config = Settings {
        automatic: false,
        periods: vec![],
        manual: vec![Manual {
            id: "R".into(),
            revision: 1,
            entered: 0,
            low: 1020,
            high: 1020,
        }],
        ..Default::default()
    };
    let c1 = sync(&mut m, 360, &a[..6], &b[..6])?;
    let contact = m.resume_study("A", Frame::Native, c1, &config)?.0;
    let context = journal.evaluate(&m, c1, events, &profile())?;
    assert_eq!(
        (contact.decision, contact.batch),
        (context.decision, context.batch)
    );
    assert_eq!(contact.study.contacts, 1);
    assert_eq!(
        context.r05.value.as_ref().unwrap().speed.phase,
        Phase::Shock
    );
    assert_eq!(context.r09.quality, Quality::Missing);
    let c2 = sync(&mut m, 420, &a[6..7], &b[6..7])?;
    let (broken, steps) = m.resume_study("A", Frame::Native, c2, &config)?;
    assert_eq!(steps, 1);
    assert_eq!(
        broken.study.tracks[0].last.as_ref().unwrap().reaction,
        Reaction::Break
    );
    let announced = journal.evaluate(&m, c2, events, &profile())?;
    assert_eq!(announced.r09.value.as_ref().unwrap()[0].surprise, Some(10));

    let mut replacement = a[5].clone();
    replacement.rev = 2;
    replacement.received = 441;
    replacement.data.quote.as_mut().unwrap().ohlc = [1000; 4];
    let c3 = sync(&mut m, 441, &[replacement], &[])?;
    let update = journal.import_json(
        r#"[{"source":"SIM","id":"report","rev":2,"published":431,
        "received":440,"data":{"News":{"actual":90,"expected":100,"until":540}}}]"#,
    )?;
    let revised = m.resume_study("A", Frame::Native, c3, &config)?.0;
    assert_eq!(revised, m.study("A", Frame::Native, c3, &config)?);
    assert_eq!((revised.study.contacts, revised.study.gaps), (0, 1));
    let changed = journal.evaluate(&m, c3, update, &profile())?;
    assert_eq!(changed.r05.quality, Quality::Delayed);
    assert_eq!(changed.r09.value.unwrap()[0].surprise, Some(-10));
    for (old, prior) in [(contact, context), (broken, announced)] {
        assert_eq!(old, m.study("A", Frame::Native, old.batch, &config)?);
        assert_eq!(
            prior,
            journal.evaluate(&m, prior.batch, prior.cut, &profile())?
        );
    }
    Ok(())
}

#[test]
fn outage_requires_a_newer_timely_recovery_even_when_messages_arrive_out_of_order() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let batch = sync(&mut m, 480, &quotes(false)[..8], &quotes(true)[..8])?;
    let mut j = Journal::default();
    let p = profile();
    let status = |id: &str, published, received, online| {
        json!([{"source":"SIM","id":id,"rev":1,"published":published,"received":received,
            "data":{"Status":{"online":online}}}])
        .to_string()
    };
    j.import_json(EVENTS)?;
    let outage = j.import_json(&status("down", 370, 371, false))?;
    let tied = j.import_json(&status("up", 370, 372, true))?;
    let delayed = j.import_json(&status("late", 390, 471, true))?;
    let restored = j.import_json(&status("ok", 400, 480, true))?;
    let future = j.import_json(&status("next", 401, 481, false))?;
    for (cut, quality) in [
        (outage, Quality::Offline),
        (tied, Quality::Offline),
        (delayed, Quality::Delayed),
        (restored, Quality::Ready),
        (future, Quality::Ready),
    ] {
        let s = j.evaluate(&m, batch, cut, &p)?;
        event_quality(&s, quality);
        price_quality(&s, Quality::Ready);
        if quality == Quality::Ready {
            assert_eq!([s.r06.known, s.r07.known, s.r09.known], [Some(480); 3]);
        }
    }
    Ok(())
}

#[test]
fn two_current_contracts_at_the_same_instant_have_no_order_even_if_one_expired() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let batch = sync(&mut m, 480, &quotes(false)[..8], &quotes(true)[..8])?;
    let contract = |id: &str, expires| {
        json!({"source":"SIM","id":id,"rev":1,"published":425,"received":430,
            "data":{"Future":{"contract":id,"price":100,"spot":99,"expires":expires}}})
    };
    for [first, second] in [[480, 900], [900, 480]] {
        let mut j = Journal::default();
        let cut =
            j.import_json(&json!([contract("A", first), contract("B", second)]).to_string())?;
        let f = j.evaluate(&m, batch, cut, &profile())?.r06;
        assert_eq!((f.quality, f.value), (Quality::Undefined, None));
    }
    Ok(())
}

#[test]
fn a_roll_depends_on_timely_receipt_of_the_previous_contract() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let batch = sync(&mut m, 480, &quotes(false)[..8], &quotes(true)[..8])?;
    let future = |id: &str, published, received| {
        json!({"source":"SIM","id":id,"rev":1,"published":published,"received":received,
            "data":{"Future":{"contract":id,"price":100,"spot":99,"expires":700}}})
    };
    for expires in [420, 700] {
        let mut j = Journal::default();
        let mut a = future("A", 300, 390);
        a["data"]["Future"]["expires"] = json!(expires);
        let delayed = j.import_json(&json!([a, future("B", 459, 460)]).to_string())?;
        let restored = j.import_json(&json!([future("C", 479, 480)]).to_string())?;
        let first = j.evaluate(&m, batch, delayed, &profile())?.r06;
        assert_eq!((first.quality, first.value), (Quality::Delayed, None));
        let next = j.evaluate(&m, batch, restored, &profile())?.r06;
        assert_eq!(next.value.unwrap().rolled_from.as_deref(), Some("B"));
    }
    Ok(())
}

#[test]
fn events_and_expiry_advance_during_a_total_price_outage() -> Result<()> {
    let mut m = Market::open(":memory:")?;
    let mut j = Journal::default();
    let cut = j.import_json(EVENTS)?;
    let p = profile();
    let eval = |db: &Market, batch| j.evaluate(db, batch, cut, &p);

    // Обе площадки недоступны уже при первом открытии.
    let empty = m.observe_at(360)?;
    let original = eval(&m, empty)?;
    price_quality(&original, Quality::Missing);
    assert_eq!(original.r09.quality, Quality::Missing);
    assert_eq!(original.r06.value.as_ref().unwrap().seconds_left, 60);
    assert_eq!(m.observe_at(360)?, empty);
    assert!(m.observe_at(359).is_err());
    assert_eq!(m.sync(375, &[])?, empty);
    let release = m.observe_at(375)?;
    assert_eq!(eval(&m, release)?.r09.value.unwrap()[0].surprise, Some(10));
    let expiry = m.observe_at(420)?;
    assert_eq!(eval(&m, expiry)?.r06.quality, Quality::Expired);
    assert_eq!(m.as_of(419)?, Some(release));

    // Восстановление обеих площадок при том же времени даёт отдельный срез.
    let (a, b) = (quotes(false), quotes(true));
    let both = sync(&mut m, 420, &a[..7], &b[..7])?;
    assert!(both > expiry);
    assert_eq!(m.observe_at(420)?, both);
    let ready = eval(&m, both)?;
    price_quality(&ready, Quality::Ready);
    let missed = m.observe_at(480)?;
    price_quality(&eval(&m, missed)?, Quality::Gap);
    let restored = sync(&mut m, 480, &a[7..8], &b[7..8])?;
    price_quality(&eval(&m, restored)?, Quality::Ready);
    price_quality(&eval(&m, expiry)?, Quality::Missing);
    assert_eq!(eval(&m, empty)?, original);
    assert_eq!(eval(&m, both)?, ready);
    Ok(())
}
