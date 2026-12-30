use alladin::archive::{
    market::{refresh::*, *},
    Result,
};
#[path = "../examples/refresh/fixture.rs"]
mod fixture;
use fixture::*;

#[test]
fn first_open_repeat_and_breaks_use_only_closed_sessions() -> Result<()> {
    let (s, c, rows, p) = source(121);
    let mut m = Market::open(":memory:")?;
    let ticket = Gate::default().begin().unwrap();
    let mut previous = 0;
    for days in [1, 1, 2, 9, 120] {
        let mut sim = Finam::new(&s, &c, &rows);
        let run = m.refresh(&mut sim, days * DAY, &p, &ticket)?;
        let added = (days - previous) as usize * COUNT;
        assert_eq!((run.steps["ema200"], run.slots_read), (added, added));
        assert_eq!(run.snapshot, m.evaluate(&p, run.snapshot.batch)?);
        if days == previous {
            assert!(sim.requests.is_empty());
            assert_eq!(run.snapshot.batch, 1);
        } else {
            assert_eq!(
                &sim.requests[..2],
                &[Request::Session, Request::Permissions]
            );
            let mut starts = Vec::new();
            for req in &sim.requests[2..] {
                let Request::Bars { start, end } = *req else {
                    panic!()
                };
                assert!(end <= days * DAY);
                starts.extend((start..end).step_by(300));
            }
            let from = (previous as usize * COUNT).saturating_sub(1);
            let expected: Vec<_> = rows[from..days as usize * COUNT]
                .iter()
                .map(|r| r.data.start)
                .collect();
            assert_eq!(starts, expected);
        }
        previous = days;
    }
    Ok(())
}

#[test]
fn holes_and_calendar_change_do_not_trigger_unrelated_requests() -> Result<()> {
    let (s, mut c, mut rows, p) = source(2);
    let mut m = Market::open(":memory:")?;
    let ticket = Gate::default().begin().unwrap();
    let mut partial = rows[..COUNT].to_vec();
    partial.remove(1);
    m.sync(
        DAY,
        &[Packet {
            key: KEY,
            series: &s,
            calendar: Some(&c),
            observations: &partial,
        }],
    )?;
    let mut sim = Finam::new(&s, &c, &rows);
    let original = m.refresh(&mut sim, DAY, &p, &ticket)?;
    assert_eq!(
        &sim.requests[2..],
        &[Request::Bars {
            start: 300,
            end: 600
        }]
    );
    c.rev += 1;
    c.received = DAY + 1;
    // Внеплановый перерыв во вторую сессию.
    c.data.remove(COUNT + 2);
    rows.remove(COUNT + 2);
    let mut sim = Finam::new(&s, &c, &rows);
    let fixed = m.refresh(&mut sim, 2 * DAY, &p, &ticket)?;
    assert_eq!(
        &sim.requests[2..],
        &[
            Request::Bars {
                start: DAY,
                end: DAY + 600
            },
            Request::Bars {
                start: DAY + 900,
                end: DAY + COUNT as i64 * 300
            }
        ]
    );
    assert_eq!(m.evaluate(&p, fixed.snapshot.batch)?, fixed.snapshot);
    assert_eq!(m.evaluate(&p, original.snapshot.batch)?, original.snapshot);
    c.rev += 1;
    c.data.remove(0);
    assert!(m
        .refresh(&mut Finam::new(&s, &c, &rows), 2 * DAY, &p, &ticket)
        .is_err());
    assert_eq!(m.current()?.unwrap(), fixed.snapshot);
    Ok(())
}

#[test]
fn late_revision_uses_exact_cut_and_safe_checkpoint() -> Result<()> {
    let (s, c, mut rows, p) = source(9);
    let mut m = Market::open(":memory:")?;
    let t = Gate::default().begin().unwrap();
    let mut correction = rows[COUNT * 6].clone();
    correction.received = 8 * DAY + 1;
    correction.rev = 2;
    correction.data.quote.as_mut().unwrap().ohlc = [50_000_000; 4];
    let start = correction.data.start;
    rows.push(correction);
    m.refresh(&mut Finam::new(&s, &c, &rows), 5 * DAY, &p, &t)?;
    let old = m.refresh(&mut Finam::new(&s, &c, &rows), 8 * DAY, &p, &t)?;
    let mut sim = Finam::new(&s, &c, &rows);
    let new = m.refresh(&mut sim, 8 * DAY + 1, &p, &t)?;
    assert_eq!(
        &sim.requests[2..],
        &[Request::Bars {
            start,
            end: start + 300
        }]
    );
    assert_eq!(new.steps["ema200"], 3 * COUNT);
    assert_ne!(old.snapshot.outputs, new.snapshot.outputs);
    assert_eq!(old.snapshot, m.evaluate(&p, old.snapshot.batch)?);
    assert_eq!(new.snapshot, m.evaluate(&p, new.snapshot.batch)?);
    assert_eq!(new.snapshot.outputs["ema200"].known, Some(8 * DAY + 1));
    let repeat = m.refresh(&mut Finam::new(&s, &c, &rows), 8 * DAY + 1, &p, &t)?;
    assert_eq!(repeat.snapshot, new.snapshot);
    assert_eq!(repeat.slots_read, 0);
    Ok(())
}

#[test]
fn failures_preserve_cut_and_partial_pages_are_never_committed() -> Result<()> {
    let (s, c, rows, p) = source(4);
    let mut m = Market::open(":memory:")?;
    let ticket = Gate::default().begin().unwrap();
    let old = m
        .refresh(&mut Finam::new(&s, &c, &rows), DAY, &p, &ticket)?
        .snapshot;
    for (reply, expected) in [
        (Reply::Offline, "сети"),
        (Reply::Timeout, "ожидания"),
        (Reply::Http(401), "401"),
        (Reply::Http(403), "403"),
        (Reply::Http(503), "503"),
        (Reply::RetryAfter(8), "429"),
        (Reply::Partial, "Неполная"),
    ] {
        let mut sim = Finam::new(&s, &c, &rows);
        sim.replies.extend([Reply::Ok, reply, reply]);
        let error = m.refresh(&mut sim, 4 * DAY, &p, &ticket).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
        assert_eq!(m.as_of(i64::MAX)?, Some(old.batch));
        assert_eq!(m.current()?.unwrap(), old);
    }
    let mut forbidden = Finam::new(&s, &c, &rows);
    forbidden.read_only = false;
    assert!(m.refresh(&mut forbidden, 4 * DAY, &p, &ticket).is_err());
    assert_eq!(forbidden.requests, [Request::Session, Request::Permissions]);
    let mut sim = Finam::new(&s, &c, &rows);
    sim.replies
        .extend([Reply::Http(401), Reply::RetryAfter(3), Reply::Duplicate]);
    let run = m.refresh(&mut sim, 4 * DAY, &p, &ticket)?;
    assert_eq!(sim.waited_seconds, 3);
    assert_eq!(
        sim.requests
            .iter()
            .filter(|r| **r == Request::Permissions)
            .count(),
        2
    );
    assert_eq!(run.snapshot.batch, old.batch + 1);
    assert_eq!(run.snapshot, m.evaluate(&p, old.batch + 1)?);
    Ok(())
}

#[test]
fn cancellation_coalescing_and_fast_reopen() -> Result<()> {
    let gate = Gate::default();
    let ticket = gate.begin().unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            assert!(gate.begin().is_none());
            gate.cancel();
            assert!(gate.begin().is_none());
        });
    });
    let (s, c, rows, p) = source(1);
    let mut sim = Finam::new(&s, &c, &rows);
    let mut m = Market::open(":memory:")?;
    assert!(m.refresh(&mut sim, DAY, &p, &ticket).is_err());
    drop(ticket);
    let running = gate.begin().unwrap();
    gate.close();
    assert!(gate.begin().is_none());
    gate.open();
    assert!(m.refresh(&mut sim, DAY, &p, &running).is_err());
    assert!(gate.begin().is_none());
    assert!(sim.requests.is_empty());
    assert!(m.current()?.is_none());
    drop(running);
    let resumed = gate.begin().unwrap();
    m.refresh(&mut sim, DAY, &p, &resumed)?;
    assert_eq!(sim.requests.len(), 3);
    gate.close();
    drop(resumed);
    assert!(gate.begin().is_none());
    Ok(())
}

#[test]
fn extending_calendar_preserves_verified_native_prefix_only() -> Result<()> {
    let (s, mut c, rows, p) = source(9);
    let mut m = Market::open(":memory:")?;
    let t = Gate::default().begin().unwrap();
    let tail = c.data.split_off(COUNT * 7);
    let base = m.refresh(&mut Finam::new(&s, &c, &rows), 7 * DAY, &p, &t)?;
    c.rev += 1;
    c.received = 8 * DAY;
    c.data.extend(tail);
    let updated = m.refresh(&mut Finam::new(&s, &c, &rows), 8 * DAY, &p, &t)?;
    assert_eq!(m.evaluate(&p, updated.snapshot.batch)?, updated.snapshot);
    assert_eq!(updated.slots_read, COUNT);
    c.rev += 1;
    c.received = 9 * DAY;
    c.data[0].tick_micros = 2;
    let revised = m.refresh(&mut Finam::new(&s, &c, &rows), 9 * DAY, &p, &t)?;
    assert_eq!(revised.slots_read, COUNT * 9);
    assert_eq!(m.evaluate(&p, revised.snapshot.batch)?, revised.snapshot);
    assert_eq!(m.evaluate(&p, base.snapshot.batch)?, base.snapshot);
    Ok(())
}

#[test]
fn retry_order_does_not_change_earliest_receive_time() -> Result<()> {
    let (s, c, mut r, p) = source(1);
    let mut last = r.last().unwrap().clone();
    last.received = DAY;
    r.push(last);
    let t = Gate::default().begin().unwrap();
    let run = |x: &[Revision<Candle>]| {
        Market::open(":memory:")?.refresh(&mut Finam::new(&s, &c, x), DAY, &p, &t)
    };
    let a = run(&r)?;
    r.reverse();
    let b = run(&r)?;
    assert_eq!(
        a.snapshot.outputs["ema200"].known,
        b.snapshot.outputs["ema200"].known
    );
    Ok(())
}

#[test]
fn same_revision_changed_on_repeat_cannot_pass_as_success() -> Result<()> {
    let (s, c, mut r, p) = source(1);
    let mut m = Market::open(":memory:")?;
    let t = Gate::default().begin().unwrap();
    r[0].rev = 2;
    m.refresh(&mut Finam::new(&s, &c, &r), DAY, &p, &t)?;
    r[0].data.quote.as_mut().unwrap().ohlc = [500; 4];
    r[0].received = DAY + 1;
    assert!(m
        .refresh(&mut Finam::new(&s, &c, &r), DAY + 1, &p, &t)
        .is_err());
    Ok(())
}

#[test]
fn extension_with_correction_and_revised_known_is_same_as_full() -> Result<()> {
    let (s, mut c, mut r, p) = source(11);
    let mut m = Market::open(":memory:")?;
    let t = Gate::default().begin().unwrap();
    let ext = c.data.split_off(COUNT * 7);
    m.refresh(&mut Finam::new(&s, &c, &r), 7 * DAY, &p, &t)?;
    c.rev = 2;
    c.received = 9 * DAY;
    c.data.extend(ext);
    r[6 * COUNT].rev = 2;
    r[6 * COUNT].received = 8 * DAY;
    r[6 * COUNT].data.quote.as_mut().unwrap().ohlc = [500; 4];
    let b = m.refresh(&mut Finam::new(&s, &c, &r), 9 * DAY, &p, &t)?;
    assert_eq!(m.evaluate(&p, b.snapshot.batch)?, b.snapshot);
    Ok(())
}
#[test]
fn lower_conflicting_revisions_do_not_depend_on_order() -> Result<()> {
    let (s, c, mut r, p) = source(1);
    let mut conflicting = r[0].clone();
    conflicting.data.quote.as_mut().unwrap().ohlc = [500; 4];
    let mut higher = r[0].clone();
    higher.rev = 2;
    higher.received = DAY;
    r.push(conflicting);
    r.push(higher);
    let t = Gate::default().begin().unwrap();
    let run = |x: &[Revision<Candle>]| {
        Market::open(":memory:")?.refresh(&mut Finam::new(&s, &c, x), DAY, &p, &t)
    };
    let a = run(&r).is_ok();
    r.reverse();
    let b = run(&r).is_ok();
    assert!(!a && !b);
    Ok(())
}
