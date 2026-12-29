use alladin::{
    archive::{parse, Archive, Result, Snapshot},
    risk,
};
use std::{env, fs::File, io::BufReader, path::Path};
fn show(s: &Snapshot) {
    println!(
        "Пакет {} · обработано {} из {} · доступно к {} UTC (Unix)",
        s.batch, s.through, s.max_slot, s.known
    );
    if let Some(gap) = s.gap() {
        println!(
            "GAP · пропущен интервал {gap}. Расчёт остановлен на последнем непрерывном участке."
        )
    }
    println!("{}", s.report);
}
fn main() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    match &args[..] {
        [cmd] if cmd == "demo" => {
            let mut db = Archive::memory("DEMO.M5")?;
            println!("Синтетические свечи M5. Только проверка расчёта.");
            for source in [
                include_str!("../fixtures/base.tsv"),
                include_str!("../fixtures/next.tsv"),
                include_str!("../fixtures/correction.tsv"),
            ] {
                let u = db.sync(&parse(source.as_bytes())?)?;
                println!(
                    "Добавлено версий {} · рассчитано свечей {} · с начала {}",
                    u.inserted, u.processed, u.rebuilt
                );
                show(&u.snapshot);
            }
            db.replay(2)?;
            println!("Повтор исходной версии совпал.\n\nНезависимый пример портфельного риска, условные данные.");
            println!("{}", risk::demo());
        }
        [cmd, db, key, input] if cmd == "sync" => {
            let rows = parse(BufReader::new(File::open(input)?))?;
            let u = Archive::open(db, key)?.sync(&rows)?;
            println!(
                "Добавлено версий {} · рассчитано свечей {} · с начала {}",
                u.inserted, u.processed, u.rebuilt
            );
            show(&u.snapshot)
        }
        [cmd, path, key] if cmd == "show" && Path::new(path).is_file() => {
            show(&Archive::read(path, key)?.latest()?)
        }
        [cmd, path, key, snapshot] if cmd == "replay" && Path::new(path).is_file() => {
            show(&Archive::read(path, key)?.replay(snapshot.parse()?)?)
        }
        _ => {
            return Err(
                "alladin demo | sync DB SERIES FILE.tsv | show DB SERIES | replay DB SERIES BATCH"
                    .into(),
            )
        }
    }
    Ok(())
}
