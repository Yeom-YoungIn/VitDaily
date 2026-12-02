use crate::storage;
use crate::strategy::StrategyKind;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum TradingMode {
    #[default]
    Paper,
    Live,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Times {
    pub judge_deadline: String,
    pub plan: String,
    pub entry_start: String,
    pub invalidation_until: String,
    pub force_close: String,
    pub day_close: String,
    #[serde(default = "default_midday_context")]
    pub midday_context: String,
    #[serde(default = "default_midday_deadline")]
    pub midday_deadline: String,
    #[serde(default = "default_midday_plan")]
    pub midday_plan: String,
}

fn default_midday_context() -> String {
    "12:00".into()
}

fn default_midday_deadline() -> String {
    "12:45".into()
}

fn default_midday_plan() -> String {
    "12:50".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoteSettings {
    pub window_days: usize,
    pub top_k: usize,
    pub min_share: f64,
    pub use_confidence: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoringSettings {
    pub regime_threshold_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RiskSettings {
    pub per_trade_stop_pct: f64,
    pub daily_loss_pct: f64,
    pub invalidation_move_pct: f64,
    pub sideways_invalidation_pct: f64,
    pub monthly_loss_pct: f64,
    pub max_entries_per_day: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Instrument {
    pub code: String,
    pub strategy: StrategyKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mapping {
    pub up: Instrument,
    pub down: Instrument,
    pub sideways: Instrument,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextSettings {
    pub recent_days: usize,
    pub history_days: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub mode: TradingMode,
    /// 0 = 미설정. 이후 태스크에서 0은 "거래 안 함"으로 취급한다.
    pub daily_budget_krw: u64,
    pub times: Times,
    pub vote: VoteSettings,
    pub scoring: ScoringSettings,
    pub risk: RiskSettings,
    pub mapping: Mapping,
    pub context: ContextSettings,
    /// KIS 요청 사이 최소 간격. 모의 서버 한도가 초당 약 1회다.
    #[serde(default = "default_kis_min_interval_ms")]
    pub kis_min_interval_ms: u64,
    /// 조회가 초당 호출 한도(EGW00215)에 걸렸을 때 재시도 횟수.
    #[serde(default = "default_three")]
    pub kis_rate_limit_retries: u32,
    /// 한도 초과 재시도 전 대기.
    #[serde(default = "default_kis_rate_limit_backoff_ms")]
    pub kis_rate_limit_backoff_ms: u64,
    /// 주문이 이 틱 수 안에 전량 체결되지 않으면 취소하고 실패로 처리한다.
    #[serde(default = "default_three")]
    pub pending_ticks: u32,
    /// 같은 매도가 이 횟수만큼 연속 실패할 때마다 알린다.
    #[serde(default = "default_three")]
    pub sell_fail_alert: u32,
}

fn default_kis_min_interval_ms() -> u64 {
    1000
}

fn default_kis_rate_limit_backoff_ms() -> u64 {
    1500
}

fn default_three() -> u32 {
    3
}

impl Default for Settings {
    fn default() -> Self {
        let s = |v: &str| v.to_string();
        let open_entry = |code: &str| Instrument { code: s(code), strategy: StrategyKind::OpenEntry };
        Self {
            mode: TradingMode::Paper,
            daily_budget_krw: 0,
            times: Times {
                judge_deadline: s("08:45"),
                plan: s("08:50"),
                entry_start: s("09:05"),
                invalidation_until: s("10:00"),
                force_close: s("15:15"),
                day_close: s("15:30"),
                midday_context: s("12:00"),
                midday_deadline: s("12:45"),
                midday_plan: s("12:50"),
            },
            vote: VoteSettings { window_days: 20, top_k: 3, min_share: 0.6, use_confidence: false },
            scoring: ScoringSettings { regime_threshold_pct: 0.5 },
            risk: RiskSettings {
                per_trade_stop_pct: 1.5,
                daily_loss_pct: 2.0,
                invalidation_move_pct: 0.7,
                sideways_invalidation_pct: 1.0,
                monthly_loss_pct: 8.0,
                max_entries_per_day: 3,
            },
            mapping: Mapping {
                up: open_entry("122630"),
                down: open_entry("252670"),
                sideways: Instrument {
                    code: s("069500"),
                    strategy: StrategyKind::RangeRevert { band_pct: 0.3 },
                },
            },
            context: ContextSettings { recent_days: 10, history_days: 60 },
            kis_min_interval_ms: default_kis_min_interval_ms(),
            kis_rate_limit_retries: default_three(),
            kis_rate_limit_backoff_ms: default_kis_rate_limit_backoff_ms(),
            pending_ticks: default_three(),
            sell_fail_alert: default_three(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonthlyBaseline {
    /// "YYYY-MM"
    pub month: String,
    pub value_krw: f64,
    /// 기준을 잡은 계좌의 모드. 모드가 다르면 다른 계좌이므로 기준을 다시 잡는다(예전 파일은 Paper).
    #[serde(default)]
    pub mode: TradingMode,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RuntimeState {
    pub halted: bool,
    pub monthly_baseline: Option<MonthlyBaseline>,
    pub stopped_on: Option<NaiveDate>,
}

pub fn load_settings(dir: &Path) -> anyhow::Result<Settings> {
    Ok(storage::read_json(&dir.join("settings.json"))?.unwrap_or_default())
}

pub fn save_settings(dir: &Path, s: &Settings) -> anyhow::Result<()> {
    storage::write_json_atomic(&dir.join("settings.json"), s)
}

pub fn load_state(dir: &Path) -> anyhow::Result<RuntimeState> {
    Ok(storage::read_json(&dir.join("state.json"))?.unwrap_or_default())
}

pub fn save_state(dir: &Path, s: &RuntimeState) -> anyhow::Result<()> {
    storage::write_json_atomic(&dir.join("state.json"), s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_without_midday_fields_load_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = serde_json::to_value(Settings::default()).unwrap();
        let times = v["times"].as_object_mut().unwrap();
        for k in ["midday_context", "midday_deadline", "midday_plan"] {
            times.remove(k);
        }
        std::fs::write(dir.path().join("settings.json"), v.to_string()).unwrap();
        let s = load_settings(dir.path()).unwrap();
        assert_eq!((s.times.midday_context.as_str(), s.times.midday_deadline.as_str(), s.times.midday_plan.as_str()), ("12:00", "12:45", "12:50"));
    }

    #[test]
    fn settings_roundtrip_keeps_defaults() {
        let dir = tempfile::tempdir().unwrap();
        save_settings(dir.path(), &Settings::default()).unwrap();
        let s = load_settings(dir.path()).unwrap();
        assert_eq!(s, Settings::default());
        assert_eq!(s.risk.per_trade_stop_pct, 1.5);
        assert_eq!(s.mapping.up.code, "122630");
        assert_eq!(s.times.force_close, "15:15");
    }

    #[test]
    fn load_settings_missing_file_returns_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_settings(dir.path()).unwrap(), Settings::default());
    }

    #[test]
    fn state_roundtrip_and_missing_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load_state(dir.path()).unwrap(), RuntimeState::default());
        let st = RuntimeState {
            halted: true,
            monthly_baseline: Some(MonthlyBaseline { month: "2026-12".into(), value_krw: 1_000_000.0, mode: TradingMode::Live }),
            stopped_on: NaiveDate::from_ymd_opt(2026, 12, 1),
        };
        save_state(dir.path(), &st).unwrap();
        assert_eq!(load_state(dir.path()).unwrap(), st);
    }
}
