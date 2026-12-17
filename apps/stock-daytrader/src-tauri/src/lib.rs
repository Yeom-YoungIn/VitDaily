pub mod accuracy;
pub mod backtest;
pub mod broker;
pub mod quantity;
pub mod clock;
pub mod commands;
pub mod comparison;
pub mod config;
pub mod context;
pub mod dashboard;
pub mod engine;
pub mod events;
pub mod journal;
pub mod judgment;
pub mod kis;
pub mod toss;
pub mod upbit;
pub mod migrate;
pub mod overnight;
mod paper_toss;
pub mod paper_upbit;
pub mod retro;
pub mod risk;
pub mod runtime;
pub mod scoring;
pub mod session;
pub mod slack;
pub mod storage;
pub mod strategy;
pub mod vote;

pub fn run() {
    tauri::Builder::default()
        .plugin(
            tauri_plugin_log::Builder::new()
                .timezone_strategy(tauri_plugin_log::TimezoneStrategy::UseLocal)
                // 기본 형식에 엔진 접두어([모의]/[실전])만 더한다. timezone_strategy가 형식을 덮으므로 그 뒤에 둔다.
                .format(|out, message, record| {
                    let p = engine::log_prefix();
                    let sep = if p.is_empty() { "" } else { " " };
                    out.finish(format_args!("{}[{}][{}] {p}{sep}{message}", chrono::Local::now().format("[%Y-%m-%d][%H:%M:%S]"), record.level(), record.target()))
                })
                .level(log::LevelFilter::Info)
                .level_for("hyper", log::LevelFilter::Warn)
                .level_for("reqwest", log::LevelFilter::Warn)
                .build(),
        )
        .plugin(tauri_plugin_notification::init())
        // 로그인 시 자동 실행은 macOS LaunchAgent로 등록한다.
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None))
        .setup(|app| {
            use tauri::Manager;
            slack::start();
            let shared = engine::Shared::default();
            app.manage(shared.clone());
            let dir = storage::data_dir();
            // 이전이 실패하면 예전 루트 데이터를 못 보는 엔진을 띄우지 않는다(원본은 그대로 남는다).
            let migrated = migrate::run(&dir, clock::now_kst().date_naive())
                .map(|o| log::info!("데이터 폴더 이전: {o:?}"))
                .and_then(|_| migrate::keys(&kis::Keychain))
                .and_then(|_| migrate::keys_bundle(&kis::Keychain));
            // 비트코인 엔진은 vitdaily 앱에 저장해 둔 업비트 키를 그대로 쓴다.
            match upbit::import_vitdaily_keys(&kis::Keychain, &upbit::VitdailyKeychain) {
                Ok(true) => log::info!("vitdaily 업비트 키를 옮겼습니다"),
                Ok(false) => {}
                Err(e) => log::warn!("vitdaily 업비트 키를 옮기지 못함: {e:#}"),
            }
            match migrated {
                Ok(()) => engine::start_enabled(app.handle(), &shared),
                Err(e) => {
                    use tauri_plugin_notification::NotificationExt;
                    log::error!("engines not started: {e:#}");
                    let body = format!("자동매매가 시작되지 않았습니다(데이터 이전 실패): {e:#}");
                    if let Err(n) = app.notification().builder().title("Stock Daytrader").body(body).show() {
                        log::error!("notification failed: {n}");
                    }
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_dashboard,
            commands::get_trades,
            commands::get_retro,
            commands::get_accuracy,
            commands::get_comparison,
            commands::get_holdings,
            commands::get_system_log,
            commands::stop_today,
            commands::resume_trading,
            commands::resume_trading_now,
            commands::get_engines,
            commands::set_engine_enabled,
            commands::get_settings,
            commands::save_settings,
            commands::save_kis_credentials,
            commands::save_toss_credentials,
            commands::save_upbit_credentials,
            commands::save_slack_webhook,
            commands::get_slack_webhook_set,
            commands::send_slack_test,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
