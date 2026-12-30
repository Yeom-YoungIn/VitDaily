use crate::storage;
use crate::strategy::StrategyKind;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TradingMode {
    #[default]
    Paper,
    Live,
}

/// 거래 시장. 국장(KOSPI200 ETF)·미장(나스닥)·비트코인(업비트 KRW-BTC)·비트코인 ETF(토스)는 투입금·상태·일지·판단을 따로 둔다.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Market {
    #[default]
    Kr,
    Us,
    /// 업비트 KRW-BTC 현물. 한국 시간, 매일 거래한다.
    Btc,
    /// 토스 비트코인 ETF(BITX·SBIT). 미국 동부 시간, 미국 거래일만 거래한다.
    BtcUs,
}

/// 시장의 시간대·통화 묶음. 한국은 KST·원, 미국은 미국 동부·달러다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Kr,
    Us,
}

/// 국장 실전 엔진의 증권사. 국장 모의는 항상 KIS, 미장은 항상 토스다.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrokerKind {
    #[default]
    Kis,
    Toss,
}

/// 국장 실전 매수 주문 방식. 매도는 항상 시장가다.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderKind {
    #[default]
    Market,
    /// 현재가에 여유(%)를 얹은 지정가. 시장가는 증권사가 상한가 기준으로 주문가능금액을 묶는다.
    Limit,
}

impl Market {
    pub const ALL: [Market; 4] = [Market::Kr, Market::Us, Market::Btc, Market::BtcUs];

    /// 시각·거래일·통화 기준(한국은 국장, 미국은 미장과 같다)
    pub fn zone(self) -> Zone {
        match self {
            Market::Kr | Market::Btc => Zone::Kr,
            Market::Us | Market::BtcUs => Zone::Us,
        }
    }

    pub fn is_btc(self) -> bool {
        matches!(self, Market::Btc | Market::BtcUs)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Times {
    pub judge_deadline: String,
    pub plan: String,
    pub entry_start: String,
    pub invalidation_until: String,
    pub force_close: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fractional_close: Option<String>,
    pub day_close: String,
    #[serde(default = "default_midday_context")]
    pub midday_context: String,
    #[serde(default = "default_midday_deadline")]
    pub midday_deadline: String,
    #[serde(default = "default_midday_plan")]
    pub midday_plan: String,
    /// 횡보 거래의 신규 매수 마감(이 시각부터 매수 안 함). None이면 마감 없음.
    #[serde(default)]
    pub sideways_entry_until: Option<String>,
    /// 정규장이 일찍 끝나는 날 종료 이만큼(분) 전에 전량 정리한다. 종료 시각을 못 읽으면 그날 신규 진입하지 않는다. None이면 보지 않는다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub early_close_lead_min: Option<u32>,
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
    /// OpenEntry 보유분이 진입가 대비 이만큼(%) 오르면 트레일링 스톱을 켠다.
    #[serde(default = "default_trailing_start_pct")]
    pub trailing_start_pct: f64,
    /// 트레일링 중 진입 이후 최고 종가에서 이만큼(%) 내려오면 판다.
    #[serde(default = "default_trailing_pct")]
    pub trailing_pct: f64,
    /// 매수 주문이 거절되면 이만큼(분) 지난 분봉부터 다시 매수한다.
    #[serde(default = "default_buy_retry_cooldown_min")]
    pub buy_retry_cooldown_min: u32,
    /// 판단 틀림 조건이 이만큼 연속한 분봉에서 이어져야 정리한다. 1이면 바로 정리한다.
    #[serde(default = "default_one")]
    pub invalidation_confirm_bars: u32,
    /// 정오 재계획 뒤에도 그 시점 지수를 기준으로 판단 틀림을 계속 본다. 끄면 재계획 뒤에는 보지 않는다.
    #[serde(default)]
    pub invalidation_rebase: bool,
    #[serde(default = "default_shadow_hold_minutes")]
    pub shadow_hold_minutes: u32,
    #[serde(default = "default_shadow_min_gap")]
    pub shadow_min_gap: f64,
}

fn default_shadow_hold_minutes() -> u32 { 45 }
fn default_shadow_min_gap() -> f64 { 0.05 }

fn default_one() -> u32 {
    1
}

/// 비트코인 엔진의 거래량 진입 조건. 직전 `window_min`분 거래량이 최근 `lookback_days`개 기록일의 같은 구간 중앙값 × `min_ratio`보다 적으면 신규 진입하지 않는다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumeGate {
    pub lookback_days: usize,
    pub window_min: u32,
    pub min_ratio: f64,
}

/// 비트코인 엔진 설정. `btc`(업비트, 한국 시간·원)와 `btc_us`(토스 ETF, 미국 동부·달러)가 같은 형식이다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BtcSettings {
    pub engines: Engines,
    pub times: Times,
    /// 실제 장 유형 채점 기준폭(%). 판단 프롬프트의 기준과 같아야 한다.
    pub regime_threshold_pct: f64,
    /// 이 장 유형으로 판단되면 거래하지 않는다(업비트는 인버스가 없어 하락도 쉰다).
    pub rest_regimes: Vec<crate::judgment::Regime>,
    pub volume: VolumeGate,
    /// 월 손실 한도 기준 금액(업비트 원, ETF 달러). 계좌에 직접 보유분이 섞여 계좌 평가액 대신 이 값 + 이번 달 일지 손익을 본다. 0이면 거래하지 않는다.
    #[serde(default)]
    pub monthly_base: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DollarPaper {
    pub cash_usd: f64,
    pub fee_rate: f64,
}

impl Default for DollarPaper {
    fn default() -> Self {
        Self { cash_usd: 1_000.0, fee_rate: 0.001 }
    }
}

/// 비트코인 모의 엔진의 가상 계좌. 시작 원화는 장부 파일이 없을 때만 쓴다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BtcPaper {
    pub cash_krw: f64,
    /// 업비트 KRW 마켓 수수료율
    pub fee_rate: f64,
}

impl Default for BtcPaper {
    fn default() -> Self {
        Self { cash_krw: 1_000_000.0, fee_rate: 0.0005 }
    }
}

impl BtcSettings {
    pub fn upbit() -> Self {
        let s = |v: &str| v.to_string();
        let btc = Instrument { code: s(crate::upbit::BTC_MARKET), name: s("비트코인"), strategy: StrategyKind::OpenEntry };
        let mapping = Mapping { up: btc.clone(), down: btc.clone(), sideways: btc };
        Self {
            engines: btc_engines(mapping),
            times: Times { invalidation_until: s("15:15"), sideways_entry_until: None, ..kr_times() },
            regime_threshold_pct: 1.0,
            rest_regimes: vec![crate::judgment::Regime::Down, crate::judgment::Regime::Sideways],
            volume: VolumeGate { lookback_days: 20, window_min: 60, min_ratio: 0.7 },
            monthly_base: 0.0,
        }
    }

    pub fn etf() -> Self {
        let s = |v: &str| v.to_string();
        let inst = |code: &str, name: &str| Instrument { code: s(code), name: s(name), strategy: StrategyKind::OpenEntry };
        let mapping = Mapping { up: inst("BITX", "2x Bitcoin Strategy ETF"), down: inst("SBIT", "ProShares UltraShort Bitcoin ETF"), sideways: inst("BITX", "2x Bitcoin Strategy ETF") };
        Self {
            engines: btc_engines(mapping),
            times: Times { invalidation_until: s("15:45"), fractional_close: None, early_close_lead_min: Some(15), ..UsSettings::default().times },
            regime_threshold_pct: 1.0,
            rest_regimes: vec![crate::judgment::Regime::Sideways],
            volume: VolumeGate { lookback_days: 20, window_min: 60, min_ratio: 0.7 },
            monthly_base: 0.0,
        }
    }
}

fn btc_engines(mapping: Mapping) -> Engines {
    let risk = RiskSettings { invalidation_move_pct: 1.0, invalidation_confirm_bars: 3, invalidation_rebase: true, ..default_risk() };
    let off = EngineSettings { rest_on_sideways: false, rest_on_weak_evidence: false, enabled: false, daily_budget_krw: 0, mapping, risk, overnight: None, monthly_target_pct: 0.0 };
    Engines { paper: off.clone(), live: off }
}

fn default_buy_retry_cooldown_min() -> u32 {
    5
}

fn default_trailing_start_pct() -> f64 {
    2.0
}

fn default_trailing_pct() -> f64 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Instrument {
    pub code: String,
    #[serde(default)]
    pub name: String,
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
pub struct EngineSettings {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rest_on_sideways: bool,
    /// 이긴 장 유형 투표자의 과반이 근거 1등급(또는 등급 없음)이면 쉼. 키가 없으면 미장 켬, 국장 끔
    #[serde(default)]
    pub rest_on_weak_evidence: bool,
    pub enabled: bool,
    /// 0 = 거래 안 함. 시장 통화 단위(국장 원, 미장 달러)다.
    pub daily_budget_krw: u64,
    pub mapping: Mapping,
    pub risk: RiskSettings,
    /// 장 마감 동시호가 야간 매수. 국장 KIS 실전에만 쓴다(SDT-DEC-45).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overnight: Option<OvernightSettings>,
    /// 대시보드에만 쓰는 월 목표 수익률(%). 0 = 표시 안 함. 키가 없으면 국장 실전만 1.5
    #[serde(default)]
    pub monthly_target_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OvernightSettings {
    pub enabled: bool,
    pub code: String,
    pub buy_time: String,
    /// 데이트레이딩 정리를 이 시각까지 기다린다. 지나면 그날은 사지 않는다(랜덤엔드 전 접수).
    pub buy_deadline: String,
    /// 종가 단일가 랜덤엔드(최대 15:30:30) 뒤 체결을 다시 확인하는 시각
    pub confirm_time: String,
    pub target_vol_pct: f64,
    pub lookback_nights: usize,
    /// 이번 달 야간 손익이 −(예산 × 이 값 %) 이하면 그달은 사지 않는다.
    pub monthly_stop_pct: f64,
    /// 금요일(금→월 밤)에는 사지 않는다.
    pub skip_friday: bool,
}

impl Default for OvernightSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            code: "069500".into(),
            buy_time: "15:22".into(),
            buy_deadline: "15:25".into(),
            confirm_time: "15:31".into(),
            target_vol_pct: 0.5,
            lookback_nights: 20,
            monthly_stop_pct: 6.0,
            skip_friday: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Engines {
    pub paper: EngineSettings,
    pub live: EngineSettings,
}

impl Engines {
    pub fn get_mut(&mut self, mode: TradingMode) -> &mut EngineSettings {
        match mode {
            TradingMode::Paper => &mut self.paper,
            TradingMode::Live => &mut self.live,
        }
    }
}

/// 국장 실전 월 목표 수익률 기본값(%). QQQ 10년 평균 총수익률의 월 환산이며 설정에서 바꾼다.
const KR_LIVE_MONTHLY_TARGET_PCT: f64 = 1.5;

impl Default for Engines {
    fn default() -> Self {
        Self {
            paper: EngineSettings { rest_on_sideways: false, rest_on_weak_evidence: false, enabled: true, daily_budget_krw: 0, mapping: kr_mapping(), risk: default_risk(), overnight: None, monthly_target_pct: 0.0 },
            live: EngineSettings { rest_on_sideways: false, rest_on_weak_evidence: false, enabled: false, daily_budget_krw: 0, mapping: kr_mapping(), risk: default_risk(), overnight: None, monthly_target_pct: KR_LIVE_MONTHLY_TARGET_PCT },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub mode: TradingMode,
    /// 0 = 미설정. 이후 태스크에서 0은 "거래 안 함"으로 취급한다.
    pub daily_budget_krw: u64,
    pub times: Times,
    pub vote: VoteSettings,
    pub scoring: ScoringSettings,
    /// 실행용 값. 저장하지 않고 `for_engine`이 그 엔진 값으로 채운다.
    #[serde(skip, default = "default_risk")]
    pub risk: RiskSettings,
    /// 실행용 값. 저장하지 않고 `for_engine`이 그 엔진 값으로 채운다.
    #[serde(skip, default = "kr_mapping")]
    pub mapping: Mapping,
    /// 실행용 값. 저장하지 않고 `for_engine`이 그 엔진 값으로 채운다.
    #[serde(skip)]
    pub overnight: Option<OvernightSettings>,
    /// 실행용 값. 손익을 반영한 오늘 계획 투입금으로 `run_day`가 채운다. None이면 `daily_budget_krw`.
    #[serde(skip)]
    pub plan_budget_krw: Option<u64>,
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
    /// Slack 알림 전송 한 건의 제한 시간.
    #[serde(default = "default_slack_timeout_ms")]
    pub slack_timeout_ms: u64,
    /// 주문이 이 틱 수 안에 전량 체결되지 않으면 취소하고 실패로 처리한다.
    #[serde(default = "default_three")]
    pub pending_ticks: u32,
    /// 같은 매도가 이 횟수만큼 연속 실패할 때마다 알린다.
    #[serde(default = "default_three")]
    pub sell_fail_alert: u32,
    /// 예전 파일에 없으면 `load_settings`가 최상위 `mode`·`daily_budget_krw`로 채운다.
    #[serde(default)]
    pub engines: Engines,
    /// 추정 수수료율(매수·매도 각각)
    #[serde(default = "default_fee_rate")]
    pub fee_rate: f64,
    /// 백테스트·회고가 가정하는 슬리피지(한쪽 체결당 %). 엔진과 무관한 공용 값이다.
    #[serde(default = "default_backtest_slippage_pct")]
    pub backtest_slippage_pct: f64,
    /// 장중 비교용 분봉 파일을 저장하는 간격(분)
    #[serde(default = "default_bars_save_interval_min")]
    pub bars_save_interval_min: u32,
    /// 틱마다 빠진 분봉을 거슬러 채우는 조회 최대 횟수. 0이면 채우지 않는다.
    #[serde(default = "default_backfill_pages_per_tick")]
    pub backfill_pages_per_tick: u32,
    #[serde(default)]
    pub us: UsSettings,
    /// 국장 실전 엔진 증권사. 엔진이 꺼져 있을 때만 바꿀 수 있다.
    #[serde(default)]
    pub kr_live_broker: BrokerKind,
    /// 비트코인 모의 엔진의 가상 계좌
    #[serde(default)]
    pub btc_paper: BtcPaper,
    #[serde(default)]
    pub us_paper: DollarPaper,
    #[serde(default)]
    pub btc_us_paper: DollarPaper,
    /// 국장 실전 매수 주문 방식. 엔진이 꺼져 있을 때만 바꿀 수 있다.
    #[serde(default)]
    pub kr_live_order: OrderKind,
    /// 국내 실전 정오 재계획으로 시작한 횡보 전략의 최대 보유 시간.
    #[serde(default = "default_kr_afternoon_hold")]
    pub kr_afternoon_hold_minutes: std::num::NonZeroU32,
    /// 지정가 매수 여유(%). 일반 종목
    #[serde(default = "default_kr_limit_offset_pct")]
    pub kr_limit_offset_pct: f64,
    /// 지정가 매수 여유(%). 종목 이름에 "레버리지"·"2X"가 들어간 종목
    #[serde(default = "default_kr_limit_offset_leverage_pct")]
    pub kr_limit_offset_leverage_pct: f64,
    /// 런타임·화면이 쓰는 시장(`for_market`이 정한다). 저장하지 않는다.
    #[serde(skip)]
    pub market: Market,
    #[serde(default = "BtcSettings::upbit")]
    pub btc: BtcSettings,
    #[serde(default = "BtcSettings::etf")]
    pub btc_us: BtcSettings,
    /// 실행용 값. 이 장 유형 판단이면 쉰다(`for_market`이 채운다).
    #[serde(skip)]
    pub rest_regimes: Vec<crate::judgment::Regime>,
    /// 실행용 값. 거래량 진입 조건(비트코인 엔진만)
    #[serde(skip)]
    pub volume_gate: Option<VolumeGate>,
}

/// 미장(나스닥) 엔진 설정. 시각은 미국 동부 시간, 투입금(`daily_budget_krw` 키)은 달러다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UsSettings {
    pub engines: Engines,
    pub times: Times,
    /// 장 유형 판단에 쓰는 지수 대용 종목(KOSPI200 지수 역할)
    pub index_code: String,
    pub paper_index_code: String,
    /// 즉시 체결용 지정가 여유(%). 매수는 현재가보다 높게, 매도는 낮게 낸다.
    pub limit_offset_pct: f64,
    /// 월 손실 한도 기준 금액(달러). 토스 계좌에 자동매매와 무관한 보유분이 있어 계좌 평가액 대신 쓴다. 0이면 거래하지 않는다.
    pub monthly_base_usd: f64,
    pub fractional_buffer_pct: f64,
    pub fractional_min_usd: f64,
    /// 토스 초당 호출 한도(429) 재시도 횟수
    pub toss_rate_limit_retries: u32,
    /// 429 응답에 Retry-After 가 없을 때 재시도 전 대기
    pub toss_rate_limit_backoff_ms: u64,
}

impl Default for UsSettings {
    fn default() -> Self {
        let s = |v: &str| v.to_string();
        let off = EngineSettings { rest_on_sideways: false, rest_on_weak_evidence: true, enabled: false, daily_budget_krw: 0, mapping: us_mapping(), risk: default_risk(), overnight: None, monthly_target_pct: 0.0 };
        Self {
            engines: Engines { paper: off.clone(), live: off },
            // 진입 시작·무효화 종료는 국장의 개장 대비 간격(+5분, +60분)을 09:30 개장에 옮긴 값이다.
            times: Times {
                judge_deadline: s("09:05"),
                plan: s("09:10"),
                entry_start: s("09:35"),
                invalidation_until: s("10:30"),
                force_close: s("15:45"),
                fractional_close: Some(s("14:50")),
                day_close: s("16:00"),
                midday_context: s("10:40"),
                midday_deadline: s("11:25"),
                midday_plan: s("11:30"),
                sideways_entry_until: None,
                early_close_lead_min: None,
            },
            index_code: s("QQQ"),
            paper_index_code: s("QQQ"),
            limit_offset_pct: 0.3,
            monthly_base_usd: 0.0,
            fractional_buffer_pct: 0.5,
            fractional_min_usd: 1.0,
            toss_rate_limit_retries: 3,
            toss_rate_limit_backoff_ms: 1000,
        }
    }
}

impl UsSettings {
    pub fn fractional_close(&self) -> anyhow::Result<chrono::NaiveTime> {
        let time = crate::clock::parse_hm(self.times.fractional_close.as_deref().unwrap_or(""))?;
        anyhow::ensure!(time > Market::Us.open() && time < fractional_deadline(), "소수점 정리 시각은 09:30 이후 15:00 전이어야 합니다");
        Ok(time)
    }

    pub fn fractional_cents(&self, budget: f64, cash: f64) -> Option<u64> {
        if !(budget.is_finite() && cash.is_finite() && (0.0..100.0).contains(&self.fractional_buffer_pct) && self.fractional_min_usd > 0.0) {
            return None;
        }
        // 센트 경계의 1.13달러가 이진 곱셈 뒤 112센트로 내림되지 않게 십진 분수로 계산한다.
        fn ratio(value: f64) -> Option<(u128, u128)> {
            let text = value.to_string();
            let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
            let units = format!("{whole}{fraction}").parse().ok()?;
            Some((units, 10u128.checked_pow(fraction.len() as u32)?))
        }
        let (available, unit) = ratio(budget.min(cash))?;
        let (buffer, pct_unit) = ratio(self.fractional_buffer_pct)?;
        let remaining = 100u128.checked_mul(pct_unit)?.checked_sub(buffer)?;
        let cents = available.checked_mul(remaining)? / unit / pct_unit;
        let (minimum, min_unit) = ratio(self.fractional_min_usd)?;
        (cents.checked_mul(min_unit)? >= minimum.checked_mul(100)?).then(|| u64::try_from(cents).ok())?
    }
}

pub fn fractional_deadline() -> chrono::NaiveTime {
    chrono::NaiveTime::from_hms_opt(15, 0, 0).unwrap()
}

impl Settings {
    /// 이 엔진(`market`·`mode`)의 횡보 쉼 설정. 비트코인은 `rest_regimes`로 따로 쉰다.
    pub fn rest_on_sideways(&self) -> bool {
        !self.market.is_btc() && match self.mode {
            TradingMode::Paper => self.engines.paper.rest_on_sideways,
            TradingMode::Live => self.engines.live.rest_on_sideways,
        }
    }

    /// 이 엔진(`market`·`mode`)의 근거 약함 쉼 설정
    pub fn rest_on_weak_evidence(&self) -> bool {
        match self.mode {
            TradingMode::Paper => self.engines.paper.rest_on_weak_evidence,
            TradingMode::Live => self.engines.live.rest_on_weak_evidence,
        }
    }

    /// 그 시장의 시각과 엔진 목록을 선택한다. 종목과 위험 한도는 `for_engine`에서 선택한다.
    pub fn for_market(&self, market: Market) -> Settings {
        let mut s = self.clone();
        s.market = market;
        let btc = match market {
            Market::Kr => None,
            Market::Us => {
                s.times = self.us.times.clone();
                s.engines = self.us.engines.clone();
                None
            }
            Market::Btc => Some(&self.btc),
            Market::BtcUs => Some(&self.btc_us),
        };
        if let Some(b) = btc {
            (s.times, s.engines, s.scoring.regime_threshold_pct) = (b.times.clone(), b.engines.clone(), b.regime_threshold_pct);
            (s.rest_regimes, s.volume_gate) = (b.rest_regimes.clone(), Some(b.volume.clone()));
        }
        s
    }

    /// 오늘 계획 투입금. 손익 반영 전이면 설정 투입금이다.
    pub fn plan_budget(&self) -> u64 {
        self.plan_budget_krw.unwrap_or(self.daily_budget_krw)
    }

    /// 그 엔진이 쓰는 설정. `for_market` 결과의 종목 매핑·위험 한도·투입금을 그 엔진 값으로 바꾼다.
    pub fn for_engine(&self, market: Market, mode: TradingMode) -> Settings {
        let mut s = self.for_market(market);
        let e = s.engines.get_mut(mode).clone();
        (s.mapping, s.risk, s.daily_budget_krw, s.overnight) = (e.mapping, e.risk, e.daily_budget_krw, e.overnight);
        s
    }

    /// 이 엔진이 `code`를 지정가로 살 때의 여유(%). 시장가로 사면 None.
    pub fn buy_limit_offset(&self, code: &str) -> Option<f64> {
        if (self.market, self.mode, self.kr_live_order) != (Market::Kr, TradingMode::Live, OrderKind::Limit) {
            return None;
        }
        let m = &self.mapping;
        let leverage = [&m.up, &m.down, &m.sideways]
            .into_iter()
            .find(|i| i.code == code)
            .is_some_and(|i| i.name.contains("레버리지") || i.name.to_uppercase().contains("2X"));
        Some(if leverage { self.kr_limit_offset_leverage_pct } else { self.kr_limit_offset_pct })
    }

    pub fn engines_mut(&mut self, market: Market) -> &mut Engines {
        match market {
            Market::Kr => &mut self.engines,
            Market::Us => &mut self.us.engines,
            Market::Btc => &mut self.btc.engines,
            Market::BtcUs => &mut self.btc_us.engines,
        }
    }
}

fn default_fee_rate() -> f64 {
    0.00015
}

fn default_backtest_slippage_pct() -> f64 {
    0.05
}

fn default_bars_save_interval_min() -> u32 {
    5
}

fn default_backfill_pages_per_tick() -> u32 {
    10
}

fn default_slack_timeout_ms() -> u64 {
    5000
}

fn default_kis_min_interval_ms() -> u64 {
    1000
}

fn default_kis_rate_limit_backoff_ms() -> u64 {
    1500
}

fn default_kr_afternoon_hold() -> std::num::NonZeroU32 {
    std::num::NonZeroU32::new(45).unwrap()
}

fn default_kr_limit_offset_pct() -> f64 {
    0.3
}

fn default_kr_limit_offset_leverage_pct() -> f64 {
    0.5
}

fn default_three() -> u32 {
    3
}

fn us_mapping() -> Mapping {
    let kr = kr_mapping();
    let inst = |code: &str, name: &str, from: Instrument| Instrument {
        code: code.into(), name: name.into(), strategy: from.strategy,
    };
    Mapping {
        up: inst("TQQQ", "ProShares UltraPro QQQ", kr.up),
        down: inst("SQQQ", "ProShares UltraPro Short QQQ", kr.down),
        sideways: inst("QQQ", "Invesco QQQ Trust", kr.sideways),
    }
}

fn kr_mapping() -> Mapping {
    let s = |v: &str| v.to_string();
    let open_entry = |code: &str, name: &str| Instrument { code: s(code), name: s(name), strategy: StrategyKind::OpenEntry };
    Mapping {
        up: open_entry("122630", "KODEX 레버리지"),
        down: open_entry("252670", "KODEX 200선물인버스2X"),
        sideways: Instrument { code: s("069500"), name: s("KODEX 200"), strategy: StrategyKind::RangeRevert { band_pct: 0.3 } },
    }
}

fn default_risk() -> RiskSettings {
    RiskSettings {
        per_trade_stop_pct: 1.5,
        daily_loss_pct: 2.0,
        invalidation_move_pct: 0.7,
        sideways_invalidation_pct: 1.0,
        monthly_loss_pct: 8.0,
        max_entries_per_day: 3,
        trailing_start_pct: default_trailing_start_pct(),
        trailing_pct: default_trailing_pct(),
        buy_retry_cooldown_min: default_buy_retry_cooldown_min(),
        invalidation_confirm_bars: default_one(),
        invalidation_rebase: false,
        shadow_hold_minutes: default_shadow_hold_minutes(),
        shadow_min_gap: default_shadow_min_gap(),
    }
}

fn kr_times() -> Times {
    let s = |v: &str| v.to_string();
    Times {
        judge_deadline: s("08:45"),
        plan: s("08:50"),
        entry_start: s("09:05"),
        invalidation_until: s("10:00"),
        force_close: s("15:15"),
        fractional_close: None,
        day_close: s("15:30"),
        midday_context: s("12:00"),
        midday_deadline: s("12:45"),
        midday_plan: s("12:50"),
        sideways_entry_until: Some(s("14:00")),
        early_close_lead_min: None,
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: TradingMode::Paper,
            daily_budget_krw: 0,
            times: kr_times(),
            vote: VoteSettings { window_days: 20, top_k: 3, min_share: 0.6, use_confidence: false },
            scoring: ScoringSettings { regime_threshold_pct: 0.5 },
            risk: default_risk(),
            mapping: kr_mapping(),
            plan_budget_krw: None,
            overnight: None,
            context: ContextSettings { recent_days: 10, history_days: 60 },
            kis_min_interval_ms: default_kis_min_interval_ms(),
            kis_rate_limit_retries: default_three(),
            kis_rate_limit_backoff_ms: default_kis_rate_limit_backoff_ms(),
            slack_timeout_ms: default_slack_timeout_ms(),
            pending_ticks: default_three(),
            sell_fail_alert: default_three(),
            engines: Engines::default(),
            fee_rate: default_fee_rate(),
            backtest_slippage_pct: default_backtest_slippage_pct(),
            bars_save_interval_min: default_bars_save_interval_min(),
            backfill_pages_per_tick: default_backfill_pages_per_tick(),
            us: UsSettings::default(),
            kr_live_broker: BrokerKind::Kis,
            btc_paper: BtcPaper::default(),
            us_paper: DollarPaper::default(),
            btc_us_paper: DollarPaper::default(),
            kr_live_order: OrderKind::Market,
            kr_afternoon_hold_minutes: default_kr_afternoon_hold(),
            kr_limit_offset_pct: default_kr_limit_offset_pct(),
            kr_limit_offset_leverage_pct: default_kr_limit_offset_leverage_pct(),
            market: Market::Kr,
            btc: BtcSettings::upbit(),
            btc_us: BtcSettings::etf(),
            rest_regimes: Vec::new(),
            volume_gate: None,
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
    #[serde(default)]
    pub budget_base: Option<BudgetBase>,
}

/// 손익을 쌓기 시작한 투입금과 날짜. 설정 투입금이 바뀌면 그날부터 다시 쌓는다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetBase {
    pub budget: u64,
    pub since: NaiveDate,
}

/// 국장 지정가 매수 가격(원). 현재가에 `offset_pct`를 얹어 호가 단위로 올린다.
pub fn kr_limit_price(last: f64, offset_pct: f64) -> anyhow::Result<u64> {
    if !(last.is_finite() && last > 0.0) {
        anyhow::bail!("현재가가 올바르지 않아 지정가를 정하지 못함: {last}");
    }
    let target = last * (1.0 + offset_pct / 100.0);
    // 주식 호가 단위. ETF 호가 단위(1·5원)의 배수라 ETF에도 유효하다.
    let tick: u64 = match target {
        t if t < 2_000.0 => 1,
        t if t < 5_000.0 => 5,
        t if t < 20_000.0 => 10,
        t if t < 50_000.0 => 50,
        t if t < 200_000.0 => 100,
        t if t < 500_000.0 => 500,
        _ => 1_000,
    };
    // 1e-6원 여유: 10,000 × 1.005 가 10,049.999… 로 계산돼도 10,050 에 머문다.
    Ok(((target - 1e-6) / tick as f64).ceil() as u64 * tick)
}

pub fn load_settings(dir: &Path) -> anyhow::Result<Settings> {
    let Some(mut v) = storage::read_json::<serde_json::Value>(&dir.join("settings.json"))? else { return Ok(Settings::default()) };
    if let Some(o) = v.as_object_mut() {
        // 가상 계좌가 없던 버전의 숨은 모의 스위치가 자동 시작을 일으키지 않게 한다.
        for (market, account) in [("us", "us_paper"), ("btc_us", "btc_us_paper")] {
            if !o.contains_key(account) {
                if let Some(paper) = o.get_mut(market).and_then(|m| m.pointer_mut("/engines/paper")).and_then(|e| e.as_object_mut()) {
                    paper.insert("enabled".into(), json!(false));
                }
            }
        }
        // 단일 엔진 시절 파일: 최상위 mode·daily_budget_krw를 engines로 옮긴다.
        if !o.contains_key("engines") {
            let budget = o.get("daily_budget_krw").and_then(|b| b.as_u64()).unwrap_or(0);
            let live = o.get("mode").and_then(|m| m.as_str()) == Some("Live");
            o.insert("engines".into(), json!({ "paper": { "enabled": true, "daily_budget_krw": budget }, "live": { "enabled": live, "daily_budget_krw": 0 } }));
        }
        // 엔진별 mapping·risk가 없던 파일: 국장은 최상위 mapping, 미장은 us.mapping, 위험 한도는 둘 다 최상위 risk를 복사한다.
        let risk = o.get("risk").cloned();
        let kr = o.get("mapping").cloned();
        fill_engines(o.get_mut("engines"), kr, risk.clone());
        if let Some(live) = o.get_mut("engines").and_then(|e| e.get_mut("live")).and_then(|e| e.as_object_mut()) {
            live.entry("monthly_target_pct").or_insert(json!(KR_LIVE_MONTHLY_TARGET_PCT));
        }
        if let Some(us) = o.entry("us").or_insert_with(|| json!({})).as_object_mut() {
            if let Some(times) = us.get_mut("times").and_then(|t| t.as_object_mut()) {
                times.entry("fractional_close").or_insert_with(|| json!(UsSettings::default().times.fractional_close));
            }
            let off = json!({ "enabled": false, "daily_budget_krw": 0 });
            us.entry("engines").or_insert_with(|| json!({ "paper": off, "live": off }));
            let mapping = us.get("mapping").cloned().unwrap_or(serde_json::to_value(us_mapping())?);
            // 최상위 risk도 없는 새 형식 파일에서 미장 섹션만 빠졌으면 기본값을 쓴다.
            let risk = risk.unwrap_or(serde_json::to_value(default_risk())?);
            fill_engines(us.get_mut("engines"), Some(mapping), Some(risk));
            // 근거 약함 쉼은 미장 엔진에만 먼저 켠다. 국장은 serde 기본값(false)이다.
            for e in us.get_mut("engines").and_then(|e| e.as_object_mut()).into_iter().flat_map(|e| e.values_mut()).filter_map(|e| e.as_object_mut()) {
                e.entry("rest_on_weak_evidence").or_insert(json!(true));
            }
        }
    }
    Ok(serde_json::from_value(v)?)
}

fn fill_engines(engines: Option<&mut serde_json::Value>, mapping: Option<serde_json::Value>, risk: Option<serde_json::Value>) {
    let Some(engines) = engines else { return };
    for mode in ["paper", "live"] {
        let Some(e) = engines.get_mut(mode).and_then(|e| e.as_object_mut()) else { continue };
        for (k, v) in [("mapping", &mapping), ("risk", &risk)] {
            if let (false, Some(v)) = (e.contains_key(k), v) {
                e.insert(k.into(), v.clone());
            }
        }
    }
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
    fn us_paper_engines_available() {
        let mut s = Settings::default();
        for market in [Market::Us, Market::BtcUs] {
            s.engines_mut(market).paper.mapping.up.code = "TEST".into();
            assert_eq!(s.for_engine(market, TradingMode::Paper).mapping.up.code, "TEST");
            assert_ne!(s.for_engine(market, TradingMode::Live).mapping.up.code, "TEST");
        }
    }

    #[test]
    fn kr_limit_price_rounds_up_to_tick() {
        // 82,000 × 1.003 = 82,246 → 50,000~200,000원 구간 100원 단위로 올림
        assert_eq!(kr_limit_price(82_000.0, 0.3).unwrap(), 82_300);
        assert!(kr_limit_price(f64::NAN, 0.3).is_err());
    }

    #[test]
    fn buy_limit_offset_is_for_kr_live_limit_by_instrument_name() {
        let mut s = Settings { mode: TradingMode::Live, kr_live_order: OrderKind::Limit, ..Settings::default() }.for_engine(Market::Kr, TradingMode::Live);
        assert_eq!((s.buy_limit_offset("122630"), s.buy_limit_offset("069500")), (Some(0.5), Some(0.3)));
        s.kr_live_order = OrderKind::Market;
        assert_eq!(s.buy_limit_offset("122630"), None);
    }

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
    fn settings_without_us_section_load_us_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = serde_json::to_value(Settings::default()).unwrap();
        v.as_object_mut().unwrap().remove("us");
        std::fs::write(dir.path().join("settings.json"), v.to_string()).unwrap();
        let s = load_settings(dir.path()).unwrap();
        assert_eq!(s.us, UsSettings::default());
        let t = &s.us.times;
        assert_eq!(
            [&t.judge_deadline, &t.plan, &t.entry_start, &t.invalidation_until, &t.midday_context, &t.midday_deadline, &t.midday_plan, &t.force_close, &t.day_close].map(String::as_str),
            ["09:05", "09:10", "09:35", "10:30", "10:40", "11:25", "11:30", "15:45", "16:00"]
        );
        for engine in [&s.us.engines.paper, &s.us.engines.live] {
            let m = &engine.mapping;
            assert_eq!([m.up.code.as_str(), m.down.code.as_str(), m.sideways.code.as_str()], ["TQQQ", "SQQQ", "QQQ"]);
        }
        assert_eq!((s.us.limit_offset_pct, s.us.index_code.as_str(), s.us.monthly_base_usd), (0.3, "QQQ", 0.0));
        assert!(!s.us.engines.paper.enabled && !s.us.engines.live.enabled, "기존 사용자에게 미장 엔진이 저절로 켜지지 않는다");

        v["us"] = serde_json::json!({ "times": 1 });
        std::fs::write(dir.path().join("settings.json"), v.to_string()).unwrap();
        assert!(load_settings(dir.path()).is_err(), "형식이 틀린 미장 설정은 기본값으로 덮지 않고 실패한다");
    }

    #[test]
    fn weak_evidence_rest_defaults_on_for_us_engines_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = serde_json::to_value(Settings::default()).unwrap();
        for engines in ["/engines", "/us/engines"] {
            for e in ["paper", "live"] {
                v.pointer_mut(&format!("{engines}/{e}")).unwrap().as_object_mut().unwrap().remove("rest_on_weak_evidence");
            }
        }
        std::fs::write(dir.path().join("settings.json"), v.to_string()).unwrap();
        let s = load_settings(dir.path()).unwrap();
        let on = |e: &Engines| (e.paper.rest_on_weak_evidence, e.live.rest_on_weak_evidence);
        assert_eq!((on(&s.engines), on(&s.us.engines)), ((false, false), (true, true)), "키 없는 설정 파일");
        assert_eq!((on(&Settings::default().engines), on(&Settings::default().us.engines)), ((false, false), (true, true)));
        assert!(s.for_engine(Market::Us, TradingMode::Live).rest_on_weak_evidence() && !Settings { mode: TradingMode::Live, ..s.for_engine(Market::Kr, TradingMode::Live) }.rest_on_weak_evidence());

        v["us"]["engines"]["live"]["rest_on_weak_evidence"] = false.into();
        std::fs::write(dir.path().join("settings.json"), v.to_string()).unwrap();
        assert!(!load_settings(dir.path()).unwrap().us.engines.live.rest_on_weak_evidence, "미장에서 끈 값은 기본값으로 덮지 않는다");
    }

    #[test]
    fn monthly_target_defaults_to_kr_live_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = serde_json::to_value(Settings::default()).unwrap();
        for e in ["paper", "live"] {
            v["engines"][e].as_object_mut().unwrap().remove("monthly_target_pct");
        }
        std::fs::write(dir.path().join("settings.json"), v.to_string()).unwrap();
        let s = load_settings(dir.path()).unwrap();
        assert_eq!((s.engines.live.monthly_target_pct, s.engines.paper.monthly_target_pct, s.us.engines.live.monthly_target_pct), (1.5, 0.0, 0.0));
        assert_eq!(Settings::default().engines.live.monthly_target_pct, 1.5);

        v["engines"]["live"]["monthly_target_pct"] = 0.0.into();
        std::fs::write(dir.path().join("settings.json"), v.to_string()).unwrap();
        assert_eq!(load_settings(dir.path()).unwrap().engines.live.monthly_target_pct, 0.0, "끈 값은 기본값으로 덮지 않는다");
    }

    #[test]
    fn for_market_projects_us_times_and_engines() {
        let mut s = Settings::default();
        s.us.engines.paper.daily_budget_krw = 1_000;
        let us = s.for_market(Market::Us);
        assert_eq!((us.market, &us.times, &us.engines), (Market::Us, &s.us.times, &s.us.engines));
        assert_eq!(us.mapping, s.mapping, "종목은 엔진을 선택할 때 반영한다");
        assert_eq!(s.for_market(Market::Kr), s, "국장 설정은 그대로다");
    }

    #[test]
    fn legacy_settings_migrate_into_engines() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = |mode: TradingMode| {
            let mut v = serde_json::to_value(Settings { mode, daily_budget_krw: 500_000, ..Settings::default() }).unwrap();
            let o = v.as_object_mut().unwrap();
            o.remove("engines");
            o.remove("fee_rate");
            let mut m = kr_mapping();
            m.up.code = "444444".into();
            o.insert("mapping".into(), serde_json::to_value(m).unwrap());
            o.insert("risk".into(), serde_json::to_value(default_risk()).unwrap());
            v
        };
        std::fs::write(dir.path().join("settings.json"), legacy(TradingMode::Paper).to_string()).unwrap();
        let s = load_settings(dir.path()).unwrap();
        assert_eq!((s.engines.paper.enabled, s.engines.paper.daily_budget_krw), (true, 500_000));
        assert_eq!((s.engines.live.enabled, s.engines.live.daily_budget_krw), (false, 0));
        assert_eq!(s.fee_rate, 0.00015);
        assert_eq!((s.engines.paper.mapping.up.code.as_str(), s.engines.live.mapping.up.code.as_str()), ("444444", "444444"), "단일 엔진 시절 매핑도 두 엔진에 옮긴다");
        std::fs::write(dir.path().join("settings.json"), legacy(TradingMode::Live).to_string()).unwrap();
        assert!(load_settings(dir.path()).unwrap().engines.live.enabled);
        let saved = Settings { daily_budget_krw: 1, ..Settings::default() };
        save_settings(dir.path(), &saved).unwrap();
        assert_eq!(load_settings(dir.path()).unwrap().engines.paper.daily_budget_krw, 0, "engines가 있으면 그대로 쓴다");
    }

    /// 엔진 항목에 mapping·risk가 없는 예전 파일
    fn legacy_without_engine_mapping_risk() -> (serde_json::Value, Mapping, Mapping, RiskSettings) {
        let mut kr = kr_mapping();
        kr.up.code = "111111".into();
        let mut us = us_mapping();
        us.up.code = "UPRO".into();
        let risk = RiskSettings { max_entries_per_day: 7, ..default_risk() };
        let mut v = serde_json::to_value(Settings::default()).unwrap();
        v["mapping"] = serde_json::to_value(&kr).unwrap();
        v["risk"] = serde_json::to_value(&risk).unwrap();
        v["us"]["mapping"] = serde_json::to_value(&us).unwrap();
        for e in ["paper", "live"] {
            for k in ["mapping", "risk"] {
                v["engines"][e].as_object_mut().unwrap().remove(k);
                v["us"]["engines"][e].as_object_mut().unwrap().remove(k);
            }
        }
        (v, kr, us, risk)
    }

    #[test]
    fn legacy_mapping_risk_copied_to_each_engine() {
        let dir = tempfile::tempdir().unwrap();
        let (mut v, kr, us, risk) = legacy_without_engine_mapping_risk();
        std::fs::write(dir.path().join("settings.json"), v.to_string()).unwrap();
        let s = load_settings(dir.path()).unwrap();
        for e in [&s.engines.paper, &s.engines.live] {
            assert_eq!((&e.mapping, &e.risk), (&kr, &risk), "국장 엔진은 최상위 값을 받는다");
        }
        for e in [&s.us.engines.paper, &s.us.engines.live] {
            assert_eq!((&e.mapping, &e.risk), (&us, &risk), "미장 엔진은 us.mapping과 최상위 risk를 받는다");
        }

        let mut own = kr_mapping();
        own.up.code = "222222".into();
        v["engines"]["live"]["mapping"] = serde_json::to_value(&own).unwrap();
        std::fs::write(dir.path().join("settings.json"), v.to_string()).unwrap();
        let s = load_settings(dir.path()).unwrap();
        assert_eq!(s.engines.live.mapping, own, "엔진별 값이 있으면 최상위 값으로 덮지 않는다");
        assert_eq!(s.engines.paper.mapping, kr);
    }

    #[test]
    fn engine_settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.json"), legacy_without_engine_mapping_risk().0.to_string()).unwrap();
        let migrated = load_settings(dir.path()).unwrap();
        save_settings(dir.path(), &migrated).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("settings.json")).unwrap()).unwrap();
        assert!(saved.get("mapping").is_none() && saved.get("risk").is_none() && saved["us"].get("mapping").is_none(), "최상위 값은 저장하지 않는다");
        let reloaded = load_settings(dir.path()).unwrap();
        assert_eq!(reloaded, migrated);
        assert_eq!(reloaded.engines.paper.mapping.up.code, "111111");
    }

    #[test]
    fn live_change_leaves_paper() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        s.engines.live.mapping.up.code = "333333".into();
        s.engines.live.risk.max_entries_per_day = 9;
        save_settings(dir.path(), &s).unwrap();
        let s = load_settings(dir.path()).unwrap();
        let (paper, live) = (s.for_engine(Market::Kr, TradingMode::Paper), s.for_engine(Market::Kr, TradingMode::Live));
        assert_eq!((live.mapping.up.code.as_str(), live.risk.max_entries_per_day), ("333333", 9));
        assert_eq!((&paper.mapping, &paper.risk), (&kr_mapping(), &default_risk()), "실전만 바꾸면 모의는 그대로다");
    }

    #[test]
    fn for_engine_projects_engine_settings() {
        let mut s = Settings::default();
        s.us.engines.live.mapping.up.code = "SOXL".into();
        s.us.engines.live.risk.trailing_pct = 4.0;
        s.us.engines.live.daily_budget_krw = 123;
        let us_live = s.for_engine(Market::Us, TradingMode::Live);
        assert_eq!((&us_live.mapping, &us_live.risk, &us_live.times), (&s.us.engines.live.mapping, &s.us.engines.live.risk, &s.us.times));
        assert_eq!(us_live.daily_budget_krw, 123);
        let us_paper = s.for_engine(Market::Us, TradingMode::Paper);
        assert_eq!((&us_paper.mapping, &us_paper.risk), (&s.us.engines.paper.mapping, &s.us.engines.paper.risk));
    }

    #[test]
    fn instrument_names_default() {
        let m = Settings::default().mapping;
        assert_eq!([m.up.name.as_str(), m.down.name.as_str(), m.sideways.name.as_str()], ["KODEX 레버리지", "KODEX 200선물인버스2X", "KODEX 200"]);
        let dir = tempfile::tempdir().unwrap();
        let mut v = serde_json::to_value(Settings::default()).unwrap();
        v["engines"]["paper"]["mapping"]["up"].as_object_mut().unwrap().remove("name");
        std::fs::write(dir.path().join("settings.json"), v.to_string()).unwrap();
        assert_eq!(load_settings(dir.path()).unwrap().engines.paper.mapping.up.name, "");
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
    fn fractional_cents_caps_at_cash_and_floors_before_minimum() {
        let mut us = UsSettings::default();
        assert_eq!(us.fractional_cents(75.0, 30.27), Some(3011));
        assert_eq!(us.fractional_cents(1.0, 75.0), None);
        us.fractional_buffer_pct = 0.0;
        assert_eq!(us.fractional_cents(75.0, 1.13), Some(113));
    }

    #[test]
    fn fractional_settings_legacy_defaults() {
        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy["us"]["times"].as_object_mut().unwrap().remove("fractional_close");
        legacy["us"].as_object_mut().unwrap().remove("fractional_buffer_pct");
        legacy["us"].as_object_mut().unwrap().remove("fractional_min_usd");
        let dir = tempfile::tempdir().unwrap();
        save_settings(dir.path(), &Settings::default()).unwrap();
        std::fs::write(dir.path().join("settings.json"), legacy.to_string()).unwrap();
        let got = serde_json::to_value(load_settings(dir.path()).unwrap()).unwrap();
        assert_eq!(got["us"]["times"]["fractional_close"], "14:50");
        assert_eq!(got["us"]["fractional_buffer_pct"], 0.5);
        assert_eq!(got["us"]["fractional_min_usd"], 1.0);
        assert!(got["times"].get("fractional_close").is_none());
    }

    #[test]
    fn overnight_block_survives_settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = serde_json::to_value(Settings::default()).unwrap();
        v["engines"]["live"]["overnight"] = serde_json::json!({"enabled": true});
        storage::write_json_atomic(&dir.path().join("settings.json"), &v).unwrap();
        let s = load_settings(dir.path()).unwrap();
        let back = serde_json::to_value(&s).unwrap();
        assert_eq!(back["engines"]["live"]["overnight"]["enabled"], true);
        let o = s.for_engine(Market::Kr, TradingMode::Live).overnight.expect("실전 엔진 값으로 채운다");
        assert_eq!((o.enabled, o.code.as_str(), o.buy_time.as_str()), (true, "069500", "15:22"));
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
            budget_base: None,
        };
        save_state(dir.path(), &st).unwrap();
        assert_eq!(load_state(dir.path()).unwrap(), st);
    }

    #[test]
    fn us_paper_legacy_settings() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = serde_json::to_value(Settings::default()).unwrap();
        v["us"].as_object_mut().unwrap().remove("paper_index_code");
        for market in ["us", "btc_us"] { v[market]["engines"]["paper"]["enabled"] = json!(true); }
        for k in ["us_paper", "btc_us_paper"] { v.as_object_mut().unwrap().remove(k); }
        storage::write_json_atomic(&dir.path().join("settings.json"), &v).unwrap();
        let s = load_settings(dir.path()).unwrap();
        assert!(!s.us.engines.paper.enabled && !s.btc_us.engines.paper.enabled);
        assert_eq!(s.us.paper_index_code, "QQQ");
        let result = serde_json::to_value(s).unwrap();
        for k in ["us_paper", "btc_us_paper"] {
            assert_eq!(result[k]["cash_usd"], 1000.0);
            assert_eq!(result[k]["fee_rate"], 0.001);
        }
    }
}
