#[path = "../examples/meta/sample.rs"]
mod sample;
use alladin::{archive::Result, context::Journal};
use sample::{sample, DAY, DAYS};
use serde_json::json;

#[test]
fn old_cut_ignores_later_news_facts_and_changed_profile() -> Result<()> {
    let (mut db, p, profile, mut feed, end) = sample(false, 2)?;
    db.research(&p, 1)?;
    let first = db.meta(&p, 1, &profile, &feed, 1)?;
    assert_eq!(first.len(), 1);
    let r = &first[0];
    assert_eq!(r.decision, 120 * DAY + 31 * 300);
    assert_eq!(r.evidence.ema_touch, Some(true));
    assert!(r.evidence.wedge && r.evidence.hour_slope < 0);
    assert!(r.fact.is_none());
    assert!(r
        .targets
        .iter()
        .all(|e| e.reason.is_some() && e.published.is_none()));
    let mut wrong = profile.clone();
    wrong.max_age += 1;
    assert!(db.meta(&p, 1, &wrong, &feed, 1).is_err());
    assert!(db.meta_report(&p, 1).is_err());
    let future = json!([{"id":"n0","rev":2,"source":"LOCAL","published":r.decision,
        "received":r.decision+1,"data":{"News":{"actual":1,"expected":0,"until":r.decision+300}}}]);
    assert_eq!(feed.import_json(&future.to_string())?, 2);
    assert_eq!(feed.import_json(&future.to_string())?, 2);
    db.research(&p, end)?;
    let done = db.meta(&p, end, &profile, &feed, 2)?;
    assert!(done[0].fact.is_some());
    assert_eq!(done[0].targets, first[0].targets);
    assert_eq!(done[0].evidence, first[0].evidence);
    assert_eq!(db.meta_journal(&p, 1)?, first);
    assert!(db.meta_journal(&p, 2)?[0].fact.is_some());
    let (mut repeat, p, profile, _, end) = sample(false, 2)?;
    repeat.research(&p, end)?;
    let restored = repeat.meta(&p, end, &profile, &feed, 2)?;
    assert_eq!(restored[0].evidence.negative_surprise, Some(true));
    assert_eq!(restored[0].targets, first[0].targets);
    Ok(())
}

#[test]
fn offline_and_missing_prices_never_become_zeroes() -> Result<()> {
    let (mut db, p, mut profile, mut feed, end) = sample(false, 8)?;
    db.research(&p, end)?;
    let cut=feed.import_json(r#"[{"source":"LOCAL","id":"offline","rev":1,"published":1,"received":1,"data":{"Status":{"online":false}}}]"#)?;
    profile.external = "UNKNOWN".into();
    let rows = db.meta(&p, end, &profile, &feed, cut)?;
    for r in &rows {
        assert_eq!(r.evidence.external_falling, None);
        assert_eq!(r.evidence.negative_surprise, None);
        assert!(r.evidence.context.contains("Offline"));
        assert!(r
            .targets
            .iter()
            .all(|e| e.candidates == [None, None] && e.groups[1..] == [None, None]));
    }
    assert!(rows.last().unwrap().targets[0].base.is_some());
    Ok(())
}

#[test]
fn batch_and_sequential_replay_agree_with_missing_packets_rolled_back() -> Result<()> {
    let days = DAYS / 18;
    let (mut db, p, profile, feed, end) = sample(false, days)?;
    db.research(&p, end)?;
    assert!(db.meta(&p, end, &profile, &feed, 2).is_err());
    let all = db.meta(&p, end, &profile, &feed, 1)?;
    assert_eq!(all.len(), days as usize);
    let (mut repeat, p, profile, feed, end) = sample(false, days)?;
    for cut in 1..=end {
        repeat.research(&p, cut)?;
        let rows = repeat.meta(&p, cut, &profile, &feed, 1)?;
        assert_eq!(rows, db.meta_journal(&p, cut)?);
    }
    assert!(all.iter().any(
        |r| r.evidence.external_falling != r.evidence.negative_surprise
            && r.targets[0].explanation.contains("не совпадают")
    ));
    Ok(())
}

#[test]
fn identical_features_and_origin_aliases_do_not_gain_an_extra_vote() -> Result<()> {
    for alias in [false, true] {
        let days = 32;
        let (mut db, p, mut profile, _, end) = sample(false, days)?;
        if alias {
            profile.source = profile.external.clone();
        }
        let mut feed = Journal::default();
        let data:Vec<_>=(0..days).map(|d|{
            let decision=(120+d)*DAY+31*300;
            let negative=if alias {d%2==0}else{d/5%2==0};
            json!({"source":profile.source,"id":format!("n{d}"),"rev":1,"published":decision,"received":decision,
                "data":{"News":{"actual":if negative {-1} else {1},"expected":0,"until":decision+300}}})
        }).collect();
        feed.import_json(&serde_json::to_string(&data)?)?;
        db.research(&p, end)?;
        let rows = db.meta(&p, end, &profile, &feed, 1)?;
        let e = &rows.last().unwrap().targets[0];
        let mix = e.candidates[0].as_ref().unwrap();
        assert_eq!(e.duplicate_of[2], Some(1));
        assert_eq!(mix.weights, [0.5, 0.5, 0.]);
        assert_eq!(mix.without_group[2], Some(mix.raw));
        assert_eq!(mix.without_group[0], e.groups[1]);
        assert_eq!(mix.without_group[1], e.groups[0]);
    }
    Ok(())
}

#[test]
fn empty_run_does_not_lock_invalid_context_forever() -> Result<()> {
    let (mut db, p, profile, feed, end) = sample(false, 1)?;
    let mut setup = p.clone();
    setup.settings.manual[0].high = 97;
    setup.settings.manual[0].low = 96;
    db.research(&setup, end)?;
    let mut invalid = profile.clone();
    invalid.external = profile.primary.clone();
    assert!(db.meta(&setup, end, &invalid, &feed, 1).is_err());
    assert!(db.meta(&setup, end, &profile, &feed, 1)?.is_empty());
    Ok(())
}

#[test]
fn later_calendar_price_and_event_revisions_leave_the_original_forecast_intact() -> Result<()> {
    use alladin::archive::market::{Packet, Window};
    let (mut db, p, profile, mut journal, end) = sample::sample(false, 12)?;
    let (mut orig, _, _, orig_journal, _) = sample::sample(false, 12)?;
    let decision = db.replay(&p.key, end)?.decision;
    orig.research(&p, end)?;
    let before = orig.meta(&p, end, &profile, &orig_journal, 1)?;
    let view = db.replay(&p.key, end)?;
    let late = decision + 60;
    let mut cal = view.calendar.clone();
    cal.rev += 1;
    cal.received = late;
    cal.confirmed = Some(late);
    cal.data.push(Window {
        start: late,
        end: late + 300,
        tick_micros: 1,
        units_per_base: 1,
    });
    let mut obs = view.slots[30].observation.clone().unwrap();
    obs.rev += 1;
    obs.received = late;
    obs.confirmed = Some(late);
    obs.data.quote.as_mut().unwrap().ohlc = [180; 4];
    let edited = db.sync(
        late,
        &[Packet {
            key: &p.key,
            series: &view.series,
            calendar: Some(&cal),
            observations: &[obs],
        }],
    )?;
    let news:Vec<_>=(0..12).map(|d|{
        let at=(120+d)*86400+31*300;
        json!({"source":"LOCAL","id":format!("n{d}"),"rev":2,"published":at,"received":at+1,"data":{"News":{"actual":if d/7%2==0{1}else{-1},"expected":0,"until":at+300}}})
    }).collect();
    let cut = journal.import_json(&serde_json::to_string(&news)?)?;
    assert_eq!(cut, 2);
    db.research(&p, edited)?;
    let after = db.meta(&p, edited, &profile, &journal, cut)?;
    assert_eq!(after.len(), 12);
    assert_eq!(after.len(), before.len());
    for (a, b) in before.iter().zip(&after) {
        assert_eq!(a.targets, b.targets);
        assert_eq!(a.calendar, b.calendar);
        assert_eq!(a.fact, b.fact);
        assert_eq!(a.evidence.negative_surprise, b.evidence.negative_surprise);
        let mut ctx: serde_json::Value = serde_json::from_str(&b.evidence.context)?;
        ctx["cut"] = json!(1);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&a.evidence.context)?,
            ctx
        );
    }
    let frozen = db.meta_journal(&p, 1)?;
    assert!(frozen[0].fact.is_none());
    assert_eq!(frozen[0].targets, before[0].targets);
    assert_eq!(db.meta(&p, edited, &profile, &orig_journal, 1)?, after);
    Ok(())
}
