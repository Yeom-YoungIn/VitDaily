pub mod broker;
pub mod clock;
pub mod commands;
pub mod config;
pub mod context;
pub mod journal;
pub mod judgment;
pub mod kis;
pub mod risk;
pub mod runtime;
pub mod scoring;
pub mod session;
pub mod storage;
pub mod strategy;
pub mod vote;

pub fn run() {
    tauri::Builder::default()
        .plugin(
            tauri_plugin_log::Builder::new()
                .timezone_strategy(tauri_plugin_log::TimezoneStrategy::UseLocal)
                .level(log::LevelFilter::Info)
                .level_for("hyper", log::LevelFilter::Warn)
                .level_for("reqwest", log::LevelFilter::Warn)
                .build(),
        )
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            use std::sync::{Arc, Mutex};
            use tauri::Manager;
            let (requests, rx) = tokio::sync::mpsc::unbounded_channel();
            let view = Arc::new(Mutex::new(runtime::RuntimeView::default()));
            app.manage(runtime::RuntimeHandle { view: view.clone(), requests });
            let dir = storage::data_dir();
            // 모드·자격증명은 시작할 때 한 번 읽는다. 바꾸면 앱을 다시 켜야 한다.
            let client = config::load_settings(&dir).and_then(|s| {
                kis::KisClient::from_keyring(s.mode, &dir, std::time::Duration::from_millis(s.kis_min_interval_ms), s.kis_rate_limit_retries, std::time::Duration::from_millis(s.kis_rate_limit_backoff_ms)).map(|k| (k, s.mode))
            });
            match client {
                Ok((kis, mode)) => {
                    view.lock().unwrap().mode = Some(mode);
                    tauri::async_runtime::spawn(runtime::run(app.handle().clone(), kis, mode, view, rx));
                }
                Err(e) => {
                    use tauri_plugin_notification::NotificationExt;
                    log::error!("runtime not started: {e:#}");
                    let body = format!("자동매매가 시작되지 않았습니다(설정 또는 KIS 자격증명 확인): {e:#}");
                    if let Err(n) = app.notification().builder().title("Stock Daytrader").body(body).show() {
                        log::error!("notification failed: {n}");
                    }
                    view.lock().unwrap().last_error = Some(format!("자동매매 시작 안 됨: {e:#}"));
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_dashboard,
            commands::stop_today,
            commands::resume_trading,
            commands::resume_trading_now,
            commands::get_settings,
            commands::save_settings,
            commands::save_kis_credentials,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
