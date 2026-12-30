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
