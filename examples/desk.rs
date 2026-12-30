//! Тот же JSON, что и у команды Tauri. Одна строка на запрос и на ответ.
//! Оболочка для локальной сверки и замеров, без сокетов или сетевых источников.
use alladin::{
    archive::{market::refresh::Gate, Result},
    desk,
};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead},
    path::PathBuf,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

fn main() -> Result<()> {
    let dir = PathBuf::from(std::env::args_os().nth(1).ok_or("Укажите каталог стенда")?);
    let gate = Gate::default();
    for line in io::stdin().lock().lines() {
        let line = line?;
        let ticket = gate.begin().ok_or("Обновление уже выполняется")?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
        let start = Instant::now();
        let reply = (|| -> Result<Value> {
            let request = serde_json::from_str(&line)?;
            let view = desk::run(&dir, request, now, &ticket)?;
            Ok(serde_json::to_value(view)?)
        })();
        let us = start.elapsed().as_micros();
        match reply {
            Ok(view) => println!("{}", json!({"view":view,"us":us})),
            Err(e) => println!("{}", json!({"error":e.to_string(),"us":us})),
        }
    }
    Ok(())
}
