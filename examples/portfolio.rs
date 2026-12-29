//! cargo run --locked --example portfolio -- fixtures/portfolio.json
use alladin::portfolio::Portfolio;
use std::{env, fs};

fn units(code: &str) -> String {
    match code {
        "RUB" => "копейки".into(),
        "USD" => "центы США".into(),
        _ => format!("младшие единицы {code}"),
    }
}

fn statement(p: &Portfolio, total: i64) -> Result<(), String> {
    for balance in &p.balances {
        println!(
            "{} ({})  Денежный остаток {}",
            balance.currency,
            units(&balance.currency),
            balance.cash_minor
        );
        for position in &balance.positions {
            let value = position.value_minor().map_err(|e| format!("{e:?}"))?;
            println!(
                "  {}  Лоты {:+}  Единиц в лоте {}  Стоимость {:+}",
                position.instrument, position.lots, position.units_per_lot, value
            );
        }
    }
    println!("Итого ({})  {}", units(&p.base), total);
    Ok(())
}

fn main() -> Result<(), String> {
    let path = env::args_os()
        .nth(1)
        .ok_or("Укажите файл учебного портфеля JSON")?;
    let data = fs::read(path).map_err(|e| e.to_string())?;
    let p: Portfolio = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
    let at = p.available_at;
    let total = p.value_at(at).map_err(|e| format!("{e:?}"))?;
    println!(
        "Учебный расчёт. Редакция {}, доступна с {} (Unix UTC). Суммы в младших единицах валют.",
        p.revision, at
    );
    println!("\nИсходный портфель");
    statement(&p, total)?;
    for target in [0, -2] {
        let v = p
            .preview_at(at, "DEMO.X", target)
            .map_err(|e| format!("{e:?}"))?;
        println!("\nDEMO.X, целевое число лотов {target}. Изменение {:+} лот., {:+} ед. Оборот {}, расходы {} ({})",
                 v.delta_lots, v.delta_units, v.turnover_minor, v.fee_minor, units(&v.currency));
        statement(&v.after, v.base_after_minor)?;
    }
    Ok(())
}
