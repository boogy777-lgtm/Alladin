use alladin::{
    archive::{market::refresh::Gate, Result},
    desk,
};
use serde_json::{json, Value};
use std::path::PathBuf;

struct Session(PathBuf);
impl Session {
    fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!("alladin-desk-{name}-{}", std::process::id())))
    }
    fn send(&self, request: Value) -> Result<Value> {
        let view = desk::run(
            &self.0,
            serde_json::from_value(request)?,
            1_798_000_000,
            &Gate::default().begin().unwrap(),
        )?;
        Ok(serde_json::to_value(view)?)
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn command_roundtrip_preserves_origin_and_prevents_duplicates() -> Result<()> {
    let s = Session::new("record");
    let open = json!({"op":"open"});
    assert!(s.send(open.clone())?["card"].is_null());
    let choose = json!({"op":"select","key":"SIM.B","lots":2});
    let first = s.send(choose.clone())?;
    let card = &first["card"];
    assert_eq!(card["options"].as_array().unwrap().len(), 4);
    assert_eq!(card["cases"].as_array().unwrap().len(), 3);
    assert!(card["market"]["targets"][0]["published"].is_null());
    assert_eq!(s.send(choose)?, first);
    assert_eq!(s.send(json!({"op":"refresh"}))?, first);
    let id = &card["id"];
    let save = json!({"op":"save","id":id,"choice":"short"});
    let saved = s.send(save.clone())?;
    assert_eq!(saved["entries"].as_array().unwrap().len(), 1);
    assert_eq!(saved["card"], *card);
    assert_eq!(s.send(save)?, saved);
    assert!(s
        .send(json!({"op":"save","id":id,"choice":"long"}))
        .is_err());
    let changed = s.send(json!({"op":"select","key":"SIM.B","lots":1}))?;
    assert_ne!(changed["card"]["id"], *id);
    assert_eq!(changed["card"]["revision"], card["revision"]);
    for stage in 1..=3 {
        let entry = s.send(json!({"op":"advance","id":id}))?;
        assert_eq!(entry["card"], *card);
        assert_eq!(entry["progress"]["stage"], stage);
        assert_eq!(entry["progress"]["fact"].is_null(), stage < 2);
        assert_eq!(
            entry["progress"]["after"].as_array().unwrap().is_empty(),
            stage < 2
        );
        assert_eq!(s.send(json!({"op":"read","id":id}))?, entry);
        let reopened = s.send(open.clone())?;
        assert_eq!(reopened["card"], changed["card"]);
        assert_eq!(reopened["progress"], entry["progress"]);
    }
    let old = s.send(json!({"op":"read","id":id}))?;
    let id2 = &changed["card"]["id"];
    assert!(s
        .send(json!({"op":"save","id":id2,"choice":"hold"}))
        .is_err());
    let replay = s.send(json!({"op":"restart","id":id2}))?;
    assert_eq!(replay["progress"]["stage"], 0);
    assert!(replay["progress"]["fact"].is_null());
    assert_eq!(replay["card"]["market"], card["market"]);
    assert_eq!(s.send(json!({"op":"read","id":id}))?, old);
    Ok(())
}

#[test]
fn money_lots_limits_and_stress_are_independent() -> Result<()> {
    let s = Session::new("risk");
    let base = s.send(json!({"op":"select","key":"SIM.B","lots":2}))?;
    let c = &base["card"];
    let opts = &c["options"];
    // +5, −3, 0 ₽ за единицу, 10 единиц в лоте, веса 3334/3333/3333 б. п.
    assert_eq!(c["value"], "1100000");
    assert_eq!(opts[0]["results"], json!(["5000", "-3000", "0"]));
    assert_eq!(opts[0]["expected"], "667");
    assert_eq!(opts[0]["es"], "3000");
    assert_eq!(opts[0]["lossBps"], 3333);
    assert_eq!(opts[1]["expected"], "1319");
    assert_eq!(opts[1]["lossBps"], 6666);
    assert_eq!(opts[1]["es"], "6015");
    assert_eq!(opts[1]["change"], "3015");
    assert_eq!(opts[2]["delta"], -3);
    assert_eq!(opts[2]["fee"], "60");
    assert_eq!(opts[2]["slip"], "30");
    assert_eq!(opts[2]["borrow"], "40");
    assert_eq!(opts[2]["cost"], "130");
    assert_eq!(opts[2]["stress"], "29870");
    assert_eq!(opts[3]["stress"], "-30");
    assert_eq!(opts[3]["expected"], "-30");
    let mut settings = c["settings"].clone();
    settings["available"] = json!(false);
    settings["collateral"] = json!("0");
    settings["stressPrice"] = json!("11500");
    let apply = |id: &Value, settings: &Value| {
        s.send(json!({"op":"apply","id":id,"lots":2,"settings":settings}))
    };
    let v = apply(&c["id"], &settings)?;
    let blocked = &v["card"]["options"];
    assert_eq!(blocked[1]["status"], "Blocked");
    assert_eq!(blocked[1]["expected"], opts[1]["expected"]);
    assert_eq!(blocked[2]["loan"], "Blocked");
    assert_eq!(blocked[2]["stress"], "-30130");
    assert_eq!(blocked[2]["es"], opts[2]["es"]);
    settings["initial"] = json!(0);
    settings["marginBps"] = Value::Null;
    settings["maxLots"] = Value::Null;
    settings["cash"] = json!("9007199254740993");
    let zero = apply(&v["card"]["id"], &settings)?;
    let z = &zero["card"];
    assert_eq!(z["value"], "9007199254740993");
    assert_eq!(z["options"].as_array().unwrap().len(), 3);
    assert_eq!(z["options"][0]["expected"], "0");
    assert_eq!(z["options"][1]["status"], "Unknown");
    assert!(z["options"][1]["required"].is_null());
    assert_eq!(z["options"][2]["status"], "Blocked");
    assert!(s
        .send(json!({"op":"save","id":z["id"],"choice":"close"}))
        .is_err());
    assert!(apply(&c["id"], &settings).is_err());
    settings["enabled"] = json!(false);
    let absent = apply(&z["id"], &settings)?;
    assert!(absent["card"]["value"].is_null());
    assert_eq!(absent["card"]["options"], json!([]));
    assert_eq!(absent["card"]["market"], c["market"]);
    Ok(())
}

#[test]
fn cancellation_overflow_and_aborted_update_keep_completed_view() -> Result<()> {
    let s = Session::new("interrupt");
    let command = json!({"op":"select","key":"SIM.B","lots":2});
    let v = s.send(command.clone())?;
    let gate = Gate::default();
    let ticket = gate.begin().unwrap();
    gate.close();
    assert!(desk::run(&s.0, serde_json::from_value(command)?, 1, &ticket).is_err());
    let card = &v["card"];
    let mut settings = card["settings"].clone();
    for (field, invalid) in [
        ("units", json!(0)),
        ("initial", json!(1.5)),
        ("sell", json!("-1")),
        ("cash", json!("9223372036854775807")),
        ("stressPrice", json!("0")),
        ("maxLots", json!(1_000_001)),
        ("marginBps", json!(10_001)),
    ] {
        settings[field] = invalid;
        assert!(s
            .send(json!({"op":"apply","id":card["id"],"lots":2,"settings":settings}))
            .is_err());
        settings[field] = card["settings"][field].clone();
    }
    let db = rusqlite::Connection::open(s.0.join("desk-v1.db"))?;
    db.execute_batch(
        "CREATE TRIGGER stop BEFORE INSERT ON active BEGIN SELECT RAISE(ABORT,'interrupted'); END",
    )?;
    let choose = json!({"op":"select","key":"SIM.B","lots":3});
    assert!(s.send(choose.clone()).is_err());
    assert_eq!(
        db.query_row("SELECT count(*) FROM cards", [], |r| r.get::<_, usize>(0))?,
        1
    );
    assert_eq!(s.send(json!({"op":"open"}))?, v);
    db.execute_batch("DROP TRIGGER stop")?;
    let changed = s.send(choose)?;
    assert_eq!(changed["card"]["lots"], 3);
    db.execute_batch("CREATE TRIGGER stop BEFORE UPDATE ON attempts BEGIN SELECT RAISE(ABORT,'interrupted'); END")?;
    let advance = json!({"op":"advance","id":changed["card"]["id"]});
    assert!(s.send(advance.clone()).is_err());
    assert_eq!(s.send(json!({"op":"open"}))?, changed);
    assert_eq!(s.send(json!({"op":"refresh"}))?, changed);
    db.execute_batch("DROP TRIGGER stop")?;
    assert_eq!(s.send(advance)?["progress"]["stage"], 1);
    Ok(())
}

#[path = "../mobile/src-tauri/src/demo.rs"]
mod demo;

#[test]
fn legacy_p1_and_p4_databases_survive_new_commands() -> Result<()> {
    use alladin::archive::market::refresh;
    let s = Session::new("legacy");
    demo::load(&s.0, demo::Action::Import)?;
    let old = demo::load(&s.0, demo::Action::Select(3))?;
    let path = s.0.join("refresh-v2.db");
    let sim = refresh::demo(&path, 1_798_000_000, &Gate::default().begin().unwrap())?;
    let paths = [s.0.join("demo-v1.db"), path.clone()];
    let bytes = || paths.each_ref().map(|p| std::fs::read(p).unwrap());
    let before = bytes();
    assert!(s.send(json!({"op":"open"}))?["card"].is_null());
    let v = s.send(json!({"op":"select","key":"SIM.B","lots":2}))?;
    s.send(json!({"op":"save","id":v["card"]["id"],"choice":"hold"}))?;
    assert_eq!(before, bytes());
    assert_eq!(demo::load(&s.0, demo::Action::Open)?, old);
    assert_eq!(refresh::saved(path)?, Some(sim));
    assert_eq!(demo::load(&s.0, demo::Action::Select(2))?.unwrap().batch, 2);
    Ok(())
}

#[test]
fn three_publications_chart_and_fact_share_one_cut() -> Result<()> {
    let s = Session::new("published");
    let v = s.send(json!({"op":"select","key":"SIM.A","lots":2}))?;
    let card = &v["card"];
    let m = &card["market"];
    let id = &card["id"];
    let evidence = &m["evidence"];
    let ctx: Value = serde_json::from_str(evidence["context"].as_str().unwrap())?;
    assert_eq!(ctx["batch"], m["batch"]);
    assert_eq!(ctx["decision"], m["decision"]);
    assert_eq!(ctx["cut"], 1);
    assert_eq!(evidence["hour_slope"], -30_000_000_000_000i64);
    assert_eq!(evidence["wedge"], true);
    assert_eq!(evidence["ema_touch"], true);
    assert_eq!(evidence["external_falling"], true);
    assert_eq!(evidence["negative_surprise"], false);
    assert_eq!(m["bars"].as_array().unwrap().len(), 31);
    assert_eq!(m["bars"][30]["end"], m["decision"]);
    assert_eq!(m["bars"][30]["ohlc"][3], 100_000_000);
    assert_eq!(m["boundaries"], json!([99_999_990, 100_000_010]));
    assert_eq!(card["cases"].as_array().unwrap().len(), 96);
    for (i, t) in m["targets"].as_array().unwrap().iter().enumerate() {
        assert_eq!(
            t["counts"],
            if i == 2 {
                json!([11, 10, 3])
            } else {
                json!([8, 8, 8])
            }
        );
        assert!(t["reason"].is_null());
        for j in 0..3 {
            assert_eq!(
                t["published"][j].as_f64(),
                Some((t["counts"][j].as_u64().unwrap() + 1) as f64 / 27.0)
            );
        }
    }
    assert!(m["targets"][0]["candidates"][1]["without_wedge"].is_array());
    assert_eq!(v["progress"]["after"], json!([]));
    assert!(v["progress"]["fact"].is_null());
    let saved = s.send(json!({"op":"save","id":id,"choice":"long"}))?;
    assert_eq!(s.send(json!({"op":"open"}))?, saved);
    s.send(json!({"op":"select","key":"SIM.B","lots":1}))?;
    let step = json!({"op":"advance","id":id});
    let pending = s.send(step.clone())?;
    assert_eq!(pending["progress"]["at"], m["due"]);
    assert!(pending["progress"]["fact"].is_null());
    assert_eq!(pending["progress"]["after"], json!([]));
    let fact = s.send(step.clone())?;
    let after = &fact["progress"]["after"];
    assert_eq!(after.as_array().unwrap().len(), 12);
    assert_eq!(after[11]["end"], m["due"]);
    assert_eq!(
        fact["progress"]["fact"]["known"],
        m["due"].as_i64().unwrap() + 60
    );
    assert_eq!(fact["progress"]["fact"]["path"], "Upper");
    assert_eq!(fact["progress"]["fact"]["direction"], "Flat");
    let corrected = s.send(step)?;
    assert_eq!(corrected["card"], *card);
    assert_eq!(corrected["progress"]["fact"], fact["progress"]["fact"]);
    assert_eq!(corrected["progress"]["after"], *after);
    let db = alladin::archive::market::Market::open(s.0.join("training-1-SIM.A.db"))?;
    let corrected_view = db.replay("SIM.A", corrected["progress"]["batch"].as_i64().unwrap())?;
    assert_eq!(
        corrected_view.slots.last().unwrap().adjusted.unwrap().close,
        94_000_000
    );
    assert_eq!(after[11]["ohlc"][3], 100_000_000);
    assert_eq!(s.send(json!({"op":"read","id":id}))?, corrected);
    assert_eq!(s.send(json!({"op":"open"}))?["card"]["key"], "SIM.B");
    Ok(())
}
