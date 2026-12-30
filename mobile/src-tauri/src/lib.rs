mod demo;

use alladin::archive::market::refresh::{self, Gate};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::Manager;

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Control {
    Open,
    Close,
    Cancel,
}

fn control(gate: &Gate, action: Control) {
    match action {
        Control::Open => gate.open(),
        Control::Close => gate.close(),
        Control::Cancel => gate.cancel(),
    }
}

#[tauri::command]
fn sim_control(gate: tauri::State<'_, Gate>, action: Control) {
    control(&gate, action);
}

// Отмена сравнения не должна погасить отдельный пример EMA200 и наоборот.
#[derive(Default)]
struct DeskGate(Gate);

#[tauri::command]
fn desk_control(gate: tauri::State<'_, DeskGate>, action: Control) {
    control(&gate.inner().0, action);
}

#[tauri::command]
async fn desk(
    app: tauri::AppHandle,
    gate: tauri::State<'_, DeskGate>,
    request: alladin::desk::Request,
) -> Result<alladin::desk::View, String> {
    let dir = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "Недоступен каталог приложения")?;
    let ticket = gate
        .inner()
        .0
        .begin()
        .ok_or("Обновление уже выполняется или экран закрыт")?;
    tauri::async_runtime::spawn_blocking(move || {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "Проверьте время устройства")?
            .as_secs() as i64;
        alladin::desk::run(&dir, request, now, &ticket).map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "Расчёт прерван. Повторите попытку.")?
}

#[tauri::command]
async fn sim_card(
    app: tauri::AppHandle,
    gate: tauri::State<'_, Gate>,
    update: bool,
) -> Result<Option<refresh::Card>, String> {
    let dir = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "Недоступен каталог приложения")?;
    let ticket = if update {
        Some(
            gate.begin()
                .ok_or("Обновление уже выполняется или экран закрыт")?,
        )
    } else {
        None
    };
    tauri::async_runtime::spawn_blocking(move || {
        let path = dir.join("refresh-v2.db");
        let Some(ticket) = ticket else {
            return refresh::saved(path)
                .map_err(|_| "Не удалось прочитать сохранённый расчёт".to_owned());
        };
        std::fs::create_dir_all(dir).map_err(|_| "Недоступен каталог приложения")?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "Проверьте время устройства")?
            .as_secs() as i64;
        refresh::demo(path, now, &ticket)
            .map(Some)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "Расчёт прерван. Повторите попытку.")?
}

#[tauri::command]
async fn load_demo(
    app: tauri::AppHandle,
    action: demo::Action,
) -> Result<Option<demo::Card>, String> {
    let dir = app
        .path()
        .app_local_data_dir()
        .map_err(|_| "Недоступен каталог приложения")?;
    tauri::async_runtime::spawn_blocking(move || {
        demo::load(&dir, action).map_err(|_| {
            "Не удалось открыть или сохранить срез. Проверьте свободное место и повторите попытку."
                .to_owned()
        })
    })
    .await
    .map_err(|_| "Расчёт прерван. Повторите попытку.")?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(Gate::default())
        .manage(DeskGate::default())
        .invoke_handler(tauri::generate_handler![
            load_demo,
            sim_control,
            sim_card,
            desk_control,
            desk
        ])
        .run(tauri::generate_context!())
        .expect("Ошибка запуска Alladin");
}
