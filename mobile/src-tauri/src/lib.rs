mod demo;

use tauri::Manager;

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
        .invoke_handler(tauri::generate_handler![load_demo])
        .run(tauri::generate_context!())
        .expect("Ошибка запуска Alladin");
}
