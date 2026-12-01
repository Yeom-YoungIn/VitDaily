pub mod broker;
pub mod clock;
pub mod config;
pub mod context;
pub mod journal;
pub mod judgment;
pub mod risk;
pub mod scoring;
pub mod session;
pub mod storage;
pub mod strategy;
pub mod vote;

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_log::Builder::new().build())
        .plugin(tauri_plugin_notification::init())
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
