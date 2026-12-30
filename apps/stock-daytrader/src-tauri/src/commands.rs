use std::path::Path;

use chrono::NaiveDate;
use serde::Serialize;
use std::sync::Mutex;
use tauri::{AppHandle, State};

use crate::clock::parse_hm;
use crate::config::{self, Instrument, Market, Settings, TradingMode};
use crate::journal::{self, DayRecord};
use crate::judgment::{load_judgments, regime_ko};
use crate::broker::{Balance, Position};
use crate::dashboard::{self, DashboardDetails, DashboardInput};
use crate::engine::{self, EngineHandle, EngineKey, EngineManager, EngineStatus, Shared};
use crate::events::{self, Event, Level};
use crate::kis::{load_credentials, save_credentials, KeyStore, KisCredentials, Keychain};
use crate::risk::{exit_ko, ExitReason};
use crate::runtime::{Request, RuntimeView};
use crate::storage::{data_dir, engine_dir, market_dir_in};
use crate::vote::{rest_ko, Decision};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DayRow {
    pub date: NaiveDate,
    pub pnl_pct: Option<f64>,
    pub label: String,
    pub hit: Option<bool>,
    pub exit_reason: Option<ExitReason>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TodayView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monthly_loss_notice: Option<String>,
    pub date: NaiveDate,
    pub decision: Decision,
    pub instrument: Option<Instrument>,
    /// 득표 1위 모델의 근거(최대 3줄)
    pub reasons: Vec<String>,
    pub status: String,
    pub unrealized_pct: Option<f64>,
    /// 오후 계획(정오 재판단·수동 재개) 요약
    pub afternoon: Option<String>,
    /// 오늘 계획 투입금(손익 반영) 한 줄
    pub budget_note: String,
    /// 모의 모드에서 지금 거래 재개를 누를 수 있으면 true
    pub can_resume: bool,
    /// 모의 모드에서 재개가 막힌 사유
    pub resume_block: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DashboardView {
    #[serde(flatten)]
    pub details: DashboardDetails,
    /// 요청한 엔진의 모드
    pub mode: TradingMode,
    /// 그 엔진이 실행 중이면 Some(mode).
    pub running_mode: Option<TradingMode>,
    pub total_value_krw: Option<f64>,
    pub month_return_pct: Option<f64>,
    pub halted: bool,
    pub today: Option<TodayView>,
    pub days: Vec<DayRow>,
    pub last_error: Option<String>,
    pub chart: Option<crate::runtime::ChartView>,
    /// 엔진이 받아 둔 잔고의 보유 종목(수량 0 제외). 잔고를 모르면 None.
    pub positions: Option<Vec<Position>>,
    /// 미장: 달러 → 원 당일 환율(잔고 응답). 화면 환산용.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fx_krw: Option<f64>,
    /// 미장: 현지 시각에 더하면 한국 시간이 되는 분(서머타임이면 780, 아니면 840).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kst_offset_minutes: Option<i32>,
}

fn day_pnl_krw(r: &DayRecord) -> f64 {
    r.realized_pnl_krw + r.carryover_pnl_krw + r.overnight_pnl_krw
}

/// 최신 날짜가 앞에 오는 일별 행
pub fn dashboard_rows_from_journal(records: &[DayRecord]) -> Vec<DayRow> {
    let mut rows: Vec<DayRow> = records
        .iter()
        .map(|r| {
            let pnl = day_pnl_krw(r);
            let budget = r.plan.budget_krw as f64;
            let (label, hit) = match &r.plan.decision {
                Decision::Rest { reason } => (format!("쉼 ({})", rest_ko(reason)), r.plan.decision.prediction().zip(r.actual_regime).map(|(p, a)| p == a)),
                Decision::Trade { regime, .. } => {
                    let hit = r.actual_regime.map(|a| a == *regime);
                    let mark = match hit {
                        Some(true) => " ✓",
                        Some(false) => " ✗",
                        None => "",
                    };
                    let exit = r.exit_reason.map(|e| format!(" ({})", exit_ko(e))).unwrap_or_default();
                    (format!("{} 판단{mark}{exit}", regime_ko(*regime)), hit)
                }
            };
            let resting = matches!(r.plan.decision, Decision::Rest { .. });
            DayRow {
                date: r.date,
                pnl_pct: (budget > 0.0 && !(resting && pnl == 0.0)).then(|| pnl / budget * 100.0),
                label,
                hit,
                exit_reason: r.exit_reason,
            }
        })
        .collect();
    rows.sort_by(|a, b| b.date.cmp(&a.date));
    rows
}

/// 이번 달 같은 모드 일지 손익을 월초 기준액에 더한 추정치. 기준액이 이번 달·같은 모드 것이 아니면 None.
pub fn month_summary(records: &[DayRecord], baseline: Option<&config::MonthlyBaseline>, month: &str, mode: TradingMode) -> (Option<f64>, Option<f64>) {
    let Some(b) = baseline.filter(|b| b.month == month && b.mode == mode && b.value_krw > 0.0) else { return (None, None) };
    let pnl: f64 = records.iter().filter(|r| r.mode == mode && r.date.format("%Y-%m").to_string() == month).map(day_pnl_krw).sum();
    (Some(b.value_krw + pnl), Some(pnl / b.value_krw * 100.0))
}

/// 대시보드 계획 아래 한 줄: 오늘 계획 투입금과, 손익이 쌓였으면 설정 투입금과 누적 손익.
fn budget_note(market: Market, plan_budget: u64, base_budget: u64) -> String {
    let money = |v: f64, signed| crate::slack::money(market, v, signed);
    let note = format!("투입금 {}", money(plan_budget as f64, false));
    if plan_budget == base_budget {
        return note;
    }
    format!("{note} (설정 {}, 누적 손익 {})", money(base_budget as f64, false), money(plan_budget as f64 - base_budget as f64, true))
}

/// `base_budget`은 오늘 계획을 세울 때 쓴 설정 투입금(`state.budget_base`)이다.
fn build_today(dir: &Path, settings: &Settings, base_budget: u64, view: &Mutex<RuntimeView>, today: NaiveDate) -> Option<TodayView> {
    let (plan, status, unrealized_pct, afternoon, can_resume, resume_block, monthly_loss_notice) = {
        let v = view.lock().unwrap();
        // 재개는 모의 전용이라 실전·미실행이면 버튼도 사유도 내보내지 않는다.
        let paper = v.mode == Some(TradingMode::Paper);
        (v.plan.clone()?, v.status.clone(), v.unrealized_pct, v.afternoon.clone(), paper && v.can_resume, v.resume_block.clone().filter(|_| paper), v.monthly_loss_notice.clone())
    };
    if plan.date != today {
        return None;
    }
    let reasons = match &plan.decision {
        Decision::Trade { voters, .. } | Decision::Rest { reason: crate::vote::RestReason::SidewaysVote { voters, .. } } => {
            let deadline = settings.market.at(today, parse_hm(&settings.times.judge_deadline).ok()?);
            let top = voters.first();
            load_judgments(dir, today, deadline)
                .into_iter()
                .filter(|j| Some(&j.model_id) == top)
                .max_by_key(|j| j.written_at)
                .map(|j| j.reasons.into_iter().take(3).collect())
                .unwrap_or_default()
        }
        Decision::Rest { .. } => vec![],
    };
    let budget_note = budget_note(settings.market, plan.budget_krw, base_budget);
    Some(TodayView { monthly_loss_notice, date: today, decision: plan.decision, instrument: plan.instrument, reasons, status, unrealized_pct, afternoon, budget_note, can_resume, resume_block })
}

#[tauri::command]
pub fn get_dashboard(market: Market, mode: TradingMode, engines: State<Shared>) -> Result<DashboardView, String> {
    let root = data_dir();
    let dir = market_dir_in(&root, market);
    let err = |e: anyhow::Error| format!("{e:#}");
    let settings = config::load_settings(&root).map_err(err)?.for_engine(market, mode);
    let snapshot = market.now();
    let key = (market, mode);
    let (handle, status) = {
        let m = engines.lock().unwrap();
        (m.handle(key), m.status(key))
    };
    let view = handle.as_ref().map(|h| h.view.clone()).unwrap_or_default();
    let running_mode = matches!(status, EngineStatus::Running | EngineStatus::Stopping).then_some(mode);
    let (last_error, broker_ok, live_day, balance, chart) = {
        let mut view = view.lock().unwrap();
        let balance = view.cached_balance().and_then(|value| value.as_ref().ok()).cloned();
        if let Some(handle) = handle.filter(|_| status == EngineStatus::Running) {
            if view.cached_balance().is_none() && !view.balance_refresh_pending {
                view.balance_refresh_pending = handle.requests.send(Request::Balance(None)).is_ok();
            }
        }
        let chart = view.chart.clone().filter(|_| status == EngineStatus::Running);
        (view.last_error.clone(), view.broker_ok, view.day_record.clone(), balance, chart)
    };
    let edir = engine_dir(market, mode);
    let mut state = config::load_state(&edir).map_err(err)?;
    // 구버전의 영구 정지 플래그로 국장 KIS 실전에 해제 버튼이 뜨지 않게 한다.
    if market == Market::Kr && mode == TradingMode::Live && settings.kr_live_broker == config::BrokerKind::Kis {
        state.halted = false;
    }
    let records = journal::load_all(&edir).map_err(err)?;
    let today = snapshot.date_naive();
    let month = today.format("%Y-%m").to_string();
    let (total_value_krw, month_return_pct) = month_summary(&records, state.monthly_baseline.as_ref(), &month, mode);
    let details = dashboard::build(DashboardInput {
        settings: &settings,
        records: &records,
        live_day: live_day.as_ref(),
        balance: balance.as_ref(),
        chart: chart.as_ref(),
        engine: &status,
        state: &state,
        now: snapshot,
        mode,
        broker_ok,
        last_error: last_error.as_deref(),
        shared_dir: &dir,
    }).map_err(err)?;
    let base_budget = state.budget_base.as_ref().filter(|b| b.since <= today).map_or(settings.daily_budget_krw, |b| b.budget);
    let mut today_view = build_today(&dir, &settings, base_budget, &view, today);
    if let (Some(i), Some(c)) = (today_view.as_mut().and_then(|t| t.instrument.as_mut()), chart.as_ref()) {
        if i.name.is_empty() && i.code == c.code {
            i.name.clone_from(&c.name);
        }
    }
    Ok(DashboardView {
        details,
        mode,
        running_mode,
        total_value_krw,
        month_return_pct,
        halted: state.halted,
        today: today_view,
        days: dashboard_rows_from_journal(&records),
        last_error,
        chart,
        fx_krw: balance.as_ref().and_then(|b| b.fx_krw),
        positions: held(balance.as_ref()),
        kst_offset_minutes: (market.zone() == config::Zone::Us).then(|| (9 * 3600 - snapshot.offset().local_minus_utc()) / 60),
    })
}

#[tauri::command]
pub fn stop_today(market: Market, mode: TradingMode, engines: State<Shared>) -> Result<(), String> {
    engines.lock().unwrap().send((market, mode), Request::Stop)
}

fn balance_handle(engines: &EngineManager, key: EngineKey) -> Result<EngineHandle, String> {
    engines.handle(key).filter(|h| h.status == EngineStatus::Running).ok_or_else(|| "엔진 꺼짐".into())
}

async fn request_balance(engines: &Shared, key: EngineKey) -> Result<Balance, String> {
    let handle = balance_handle(&engines.lock().unwrap(), key)?;
    let (send, recv) = tokio::sync::oneshot::channel();
    handle.requests.send(Request::Balance(Some(send))).map_err(|_| "엔진 꺼짐")?;
    let balance = recv.await.map_err(|_| "엔진 꺼짐")?;
    let current = balance_handle(&engines.lock().unwrap(), key)?;
    if !std::sync::Arc::ptr_eq(&handle.view, &current.view) {
        return Err("엔진 꺼짐".into());
    }
    balance
}

pub type HoldingsView = Balance;

#[tauri::command]
pub async fn get_holdings(market: Market, mode: TradingMode, engines: State<'_, Shared>) -> Result<HoldingsView, String> {
    request_balance(&engines, (market, mode)).await
}

// 기간이 길면 일지 파일을 많이 읽으므로 화면 스레드를 막지 않게 비동기 실행기에서 돌린다.
#[tauri::command(async)]
pub fn get_trades(market: Market, mode: TradingMode, from: NaiveDate, to: NaiveDate, engines: State<Shared>) -> Result<Vec<journal::TradeRow>, String> {
    let settings = config::load_settings(&data_dir()).map_err(|e| format!("{e:#}"))?.for_engine(market, mode);
    let handle = engines.lock().unwrap().handle((market, mode));
    // 일지 파일을 읽는 동안 엔진이 화면 상태를 못 쓰지 않게 복사해 두고 잠금을 푼다.
    let live = handle.as_ref().and_then(|h| h.view.lock().unwrap().day_record.clone()).filter(|day| day.mode == mode);
    let mut rows = journal::trades(&engine_dir(market, mode), from, to, settings.fee_rate, live.as_ref()).map_err(|e| format!("{e:#}"))?;
    let today = market.now().date_naive();
    if (from..=to).contains(&today) {
        let view = handle.as_ref().map(|h| h.view.lock().unwrap());
        let positions = view.as_ref().and_then(|v| v.balance.as_ref())
            .and_then(|(_, value)| value.as_ref().ok()).map(|b| &b.positions);
        let instruments = [&settings.mapping.up, &settings.mapping.down, &settings.mapping.sideways];
        for row in rows.iter_mut().filter(|row| row.at.date() == today && row.name == row.code) {
            if let Some(inst) = instruments.iter().find(|i| i.code == row.code && !i.name.is_empty()) {
                row.name.clone_from(&inst.name);
            } else if let Some(position) = positions.and_then(|p| p.iter().find(|p| p.code == row.code && !p.name.is_empty())) {
                row.name.clone_from(&position.name);
            }
        }
    }
    Ok(rows)
}

/// 장중이면 엔진 화면의 오늘 기록, 아니면 저장된 일지.
fn day_record(market: Market, mode: TradingMode, date: NaiveDate, engines: &State<Shared>) -> Result<Option<journal::DayRecord>, String> {
    let live = engines.lock().unwrap().handle((market, mode)).and_then(|h| h.view.lock().unwrap().day_record.clone());
    let live = live.filter(|day| day.mode == mode && day.date == date);
    live.map_or_else(|| journal::load_day(&engine_dir(market, mode), date), |day| Ok(Some(day))).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn get_retro(market: Market, mode: TradingMode, date: NaiveDate, engines: State<Shared>) -> Result<Option<crate::retro::RetroView>, String> {
    let settings = config::load_settings(&data_dir()).map_err(|e| format!("{e:#}"))?.for_engine(market, mode);
    let dir = engine_dir(market, mode);
    let Some(record) = day_record(market, mode, date, &engines)? else {
        return Ok(None);
    };
    let read_bars = |name: &str| -> Result<Vec<crate::strategy::Bar>, String> {
        let path = dir.join("bars").join(date.to_string()).join(format!("{name}.json"));
        Ok(crate::storage::read_json(&path).map_err(|e| format!("{e:#}"))?.unwrap_or_default())
    };
    let mut day_bars = std::collections::BTreeMap::new();
    for code in crate::retro::retro_codes(&record, &settings.mapping, &settings.times) {
        let bars = read_bars(&code)?;
        day_bars.insert(code, bars);
    }
    let index = read_bars(crate::runtime::index_bars_name(market))?;
    let events = crate::events::query(&dir, market, date, date, None, None, None);
    let retro = crate::retro::compute(market, &record, &day_bars, &index, &events, &settings.mapping, &settings.risk, &settings.times, settings.fee_rate, settings.backtest_slippage_pct);
    let other_mode = match mode {
        TradingMode::Paper => TradingMode::Live,
        TradingMode::Live => TradingMode::Paper,
    };
    // 비교 카드는 보조 정보라 다른 모드 일지를 못 읽어도 회고는 보여 준다.
    let modes = match day_record(market, other_mode, date, &engines) {
        Ok(Some(other)) => {
            let other_events = crate::events::query(&engine_dir(market, other_mode), market, date, date, None, None, None);
            let mut both = vec![crate::retro::mode_summary(&record, &events), crate::retro::mode_summary(&other, &other_events)];
            both.sort_by_key(|m| m.mode != TradingMode::Paper);
            both
        }
        Ok(None) => vec![],
        Err(e) => {
            log::warn!("{other_mode:?} 일지를 읽지 못해 모드 비교를 생략: {e}");
            vec![]
        }
    };
    Ok(Some(crate::retro::RetroView { retro, notes: crate::retro::load_notes(&market_dir_in(&data_dir(), market), mode, date), modes }))
}

#[tauri::command]
pub fn get_accuracy(market: Market, mode: TradingMode) -> Result<crate::accuracy::AccuracyReport, String> {
    let settings = config::load_settings(&data_dir()).map_err(|e| format!("{e:#}"))?.for_market(market);
    let records = journal::load_all(&engine_dir(market, mode)).map_err(|e| format!("{e:#}"))?;
    Ok(crate::accuracy::report(&records, settings.vote.window_days))
}

/// 국장 가상 4조합(앙상블·Opus 단독 × 2배·1배) 누적 비교
#[tauri::command]
pub fn get_comparison(mode: TradingMode) -> Result<crate::comparison::ComparisonReport, String> {
    // runtime처럼 엔진 모드를 넣어야 쉼·보유 시간 규칙을 그 엔진 것으로 읽는다.
    let settings = Settings { mode, ..config::load_settings(&data_dir()).map_err(|e| format!("{e:#}"))?.for_engine(Market::Kr, mode) };
    crate::comparison::report(&engine_dir(Market::Kr, mode), &settings).map_err(|e| format!("{e:#}"))
}

#[derive(Default, Serialize)]
struct EventCounts {
    info: usize,
    warn: usize,
    error: usize,
}

impl EventCounts {
    fn from_events(events: &[Event]) -> Self {
        let mut counts = Self::default();
        for event in events {
            match event.level {
                Level::Info => counts.info += 1,
                Level::Warn => counts.warn += 1,
                Level::Error => counts.error += 1,
            }
        }
        counts
    }
}

#[derive(Serialize)]
struct ServiceStatus {
    name: &'static str,
    ok: Option<bool>,
    detail: Option<String>,
}

#[derive(Serialize)]
pub struct SystemLogView {
    events: Vec<Event>,
    counts: EventCounts,
    today_counts: EventCounts,
    api_latency_ms: Option<u64>,
    services: Vec<ServiceStatus>,
    engine_status: EngineStatus,
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn get_system_log(
    market: Market, mode: TradingMode, from: NaiveDate, to: NaiveDate, level: Option<Level>,
    service: Option<String>, text: Option<String>, engines: State<Shared>,
) -> SystemLogView {
    let dir = engine_dir(market, mode);
    let today = market.now().date_naive();
    let today_events = events::query(&dir, market, today, today, None, None, None);
    let mut events = events::query(&dir, market, from, to, None, service, text);
    let counts = EventCounts::from_events(&events);
    if let Some(level) = level {
        events.retain(|event| event.level == level);
    }
    let (engine_status, handle) = {
        let engines = engines.lock().unwrap();
        (engines.status((market, mode)), engines.handle((market, mode)))
    };
    let running = matches!(engine_status, EngineStatus::Running | EngineStatus::Stopping);
    let (api_latency_ms, broker_ok, market_data_ok) = handle.filter(|_| running).map_or((None, None, None), |handle| {
        let view = handle.view.lock().unwrap();
        (view.api_latency_ms, view.broker_ok, view.market_data_ok)
    });
    let services = ["Order Worker", "Market Data", "Scheduler", "Storage", "Broker API"].map(|name| {
        let latest = today_events.iter().find(|event| event.service == name);
        let ok = match name {
            "Broker API" if matches!(engine_status, EngineStatus::Failed(_)) => Some(false),
            "Broker API" => broker_ok,
            "Scheduler" => Some(running && latest.is_none_or(|event| event.level != Level::Error)),
            "Market Data" => market_data_ok,
            _ if running || name == "Storage" => latest.map(|event| event.level == Level::Info),
            _ => None,
        };
        let detail = latest.filter(|event| ok == Some(false) && event.level == Level::Error).map(|event| event.message.clone());
        ServiceStatus { name, ok, detail }
    }).into_iter().collect();
    SystemLogView { events, counts, today_counts: EventCounts::from_events(&today_events), api_latency_ms, services, engine_status }
}

/// 실전이면 런타임에 묻지 않고 거절한다. 나머지 판정은 런타임이 오늘 상태로 한다.
pub(crate) async fn resume_now(h: &EngineHandle) -> Result<String, String> {
    let not_running = || "자동매매가 실행 중이 아닙니다".to_string();
    match h.view.lock().unwrap().mode {
        None => return Err(not_running()),
        Some(TradingMode::Live) => return Err("실전 모드에서는 사용할 수 없습니다".into()),
        Some(TradingMode::Paper) => {}
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    h.requests.send(Request::Resume(tx)).map_err(|_| not_running())?;
    rx.await.map_err(|_| not_running())?
}

/// 모의 전용 거래 재개(설계 4.6)
#[tauri::command]
pub async fn resume_trading_now(market: Market, mode: TradingMode, engines: State<'_, Shared>) -> Result<String, String> {
    let h = engines.lock().unwrap().handle((market, mode)).ok_or("자동매매가 실행 중이 아닙니다")?;
    resume_now(&h).await
}

/// 수동 해제 대상 엔진의 정지를 풀고 월 기준을 지운다.
pub(crate) fn resume_in(dir: &Path) -> anyhow::Result<()> {
    let mut st = config::load_state(dir)?;
    st.halted = false;
    st.monthly_baseline = None;
    config::save_state(dir, &st)
}

#[tauri::command]
pub fn resume_trading(market: Market, mode: TradingMode) -> Result<(), String> {
    resume_in(&engine_dir(market, mode)).map_err(|e| format!("정지 상태를 해제하지 못했습니다: {e:#}"))
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineInfo {
    pub market: Market,
    pub mode: TradingMode,
    pub enabled: bool,
    pub status: EngineStatus,
    pub has_keys: bool,
}

#[tauri::command]
pub fn get_engines(engines: State<Shared>) -> Result<Vec<EngineInfo>, String> {
    let s = config::load_settings(&data_dir()).map_err(|e| format!("설정을 읽지 못했습니다: {e:#}"))?;
    let modes: Vec<_> = {
        let m = engines.lock().unwrap();
        Market::ALL
            .into_iter()
            .flat_map(|market| {
                let e = s.for_market(market).engines;
                [(TradingMode::Paper, e.paper.enabled), (TradingMode::Live, e.live.enabled)].map(|(mode, on)| (market, mode, on, m.status((market, mode))))
            })
            .collect()
    };
    // 국장 키는 모드별 KIS 묶음, 미장·비트코인 ETF 키는 토스 묶음, 비트코인은 업비트 묶음이다.
    Ok(modes
        .into_iter()
        .map(|(market, mode, enabled, status)| EngineInfo {
            market,
            mode,
            enabled,
            status,
            has_keys: {
                let kis = |mode| load_credentials(&Keychain, mode).ok().flatten().is_some();
                let toss = || crate::toss::load_credentials(&Keychain).ok().flatten().is_some();
                match (market, mode) {
                    (Market::Us | Market::BtcUs, _) => toss(),
                    (Market::Btc, TradingMode::Paper) => true,
                    (Market::Btc, TradingMode::Live) => crate::upbit::load_credentials(&Keychain).ok().flatten().is_some(),
                    // 국장 토스도 KOSPI200 분봉은 KIS 실전 키로 받는다.
                    (Market::Kr, TradingMode::Live) if s.kr_live_broker == config::BrokerKind::Toss => toss() && kis(TradingMode::Live),
                    (Market::Kr, _) => kis(mode),
                }
            },
        })
        .collect())
}

/// 실전 켜기는 `confirmed`가 true여야 한다. 끌 때 장 밖 보유분이 있으면 경고 문구를 돌려준다.
#[tauri::command]
pub async fn set_engine_enabled(app: AppHandle, engines: State<'_, Shared>, market: Market, mode: TradingMode, enabled: bool, confirmed: bool) -> Result<Option<String>, String> {
    let shared = engines.inner().clone();
    let s2 = shared.clone();
    let key = (market, mode);
    engine::set_enabled(&shared, &data_dir(), key, enabled, confirmed, market.now(), move |view, rx| engine::launch(app, s2, key, view, rx)).await
}

#[tauri::command]
pub fn get_settings() -> Result<Settings, String> {
    config::load_settings(&data_dir()).map_err(|e| format!("설정을 읽지 못했습니다: {e:#}"))
}

/// 시각이 모두 읽히고 정오 시각이 상황 파일 < 판단 마감 < 오후 계획 < 전량 정리 순서인지 본다.
fn validate_times(t: &config::Times) -> Result<(), String> {
    let all = [
        ("judge_deadline", &t.judge_deadline),
        ("plan", &t.plan),
        ("entry_start", &t.entry_start),
        ("invalidation_until", &t.invalidation_until),
        ("force_close", &t.force_close),
        ("day_close", &t.day_close),
        ("midday_context", &t.midday_context),
        ("midday_deadline", &t.midday_deadline),
        ("midday_plan", &t.midday_plan),
    ];
    for (name, v) in all.into_iter().chain(t.sideways_entry_until.as_ref().map(|v| ("sideways_entry_until", v))) {
        parse_hm(v).map_err(|_| format!("시각 형식이 잘못되었습니다({name}: {v}). HH:MM으로 입력하세요"))?;
    }
    let hm = |v: &str| parse_hm(v).expect("checked above");
    let order = [hm(&t.midday_context), hm(&t.midday_deadline), hm(&t.midday_plan), hm(&t.force_close)];
    if !order.windows(2).all(|w| w[0] < w[1]) {
        return Err("정오 시각은 상황 파일 작성 < 정오 판단 마감 < 오후 계획 < 전량 정리 순서여야 합니다".into());
    }
    Ok(())
}

#[tauri::command]
pub fn save_settings(settings: Settings, engines: State<Shared>) -> Result<(), String> {
    let status = engines.lock().unwrap().status((Market::Kr, TradingMode::Live));
    save_settings_at(&data_dir(), settings, matches!(status, EngineStatus::Starting | EngineStatus::Running | EngineStatus::Stopping))
}

/// `kr_live_running`: 국장 실전 엔진이 켜지는 중·실행 중·정리 중이면 true
fn save_settings_at(dir: &Path, mut settings: Settings, kr_live_running: bool) -> Result<(), String> {
    validate_risk(&settings)?;
    settings.us.paper_index_code = settings.us.paper_index_code.trim().to_owned();
    if settings.us.paper_index_code.is_empty() {
        return Err("미장 모의 지수 종목 코드를 입력하세요".into());
    }
    for paper in [&settings.us_paper, &settings.btc_us_paper] {
        if !paper.cash_usd.is_finite() || paper.cash_usd < 0.0 || !(0.0..1.0).contains(&paper.fee_rate) {
            return Err("가상 달러는 0 이상, 수수료율은 0 이상 1 미만이어야 합니다".into());
        }
    }
    if settings.bars_save_interval_min == 0 {
        return Err("분봉 저장 간격은 1분 이상이어야 합니다".into());
    }
    if !(settings.vote.min_share > 0.0 && settings.vote.min_share <= 1.0) {
        return Err("최소 득표율은 0 초과 1 이하여야 합니다".into());
    }
    validate_times(&settings.times)?;
    validate_times(&settings.us.times).map_err(|e| format!("미장 {e}"))?;
    for (label, b) in [("비트코인", &settings.btc), ("비트코인 ETF", &settings.btc_us)] {
        validate_times(&b.times).map_err(|e| format!("{label} {e}"))?;
        let v = &b.volume;
        if !(b.regime_threshold_pct > 0.0 && v.lookback_days > 0 && v.window_min > 0 && v.min_ratio.is_finite() && v.min_ratio >= 0.0) {
            return Err(format!("{label} 장 유형 기준폭·거래량 조건은 0보다 커야 합니다"));
        }
        if !(b.monthly_base.is_finite() && b.monthly_base >= 0.0) {
            return Err(format!("{label} 월 손실 기준 금액은 0 이상이어야 합니다"));
        }
    }
    settings.us.fractional_close().map_err(|e| e.to_string())?;
    if !(0.0..100.0).contains(&settings.us.fractional_buffer_pct) || !settings.us.fractional_min_usd.is_finite() || settings.us.fractional_min_usd <= 0.0 {
        return Err("소수점 여유율은 0 이상 100 미만, 최소 금액은 양수여야 합니다".into());
    }
    if !(settings.us.limit_offset_pct > 0.0 && settings.us.limit_offset_pct < 100.0) {
        return Err("미장 지정가 여유는 0 초과 100 미만이어야 합니다".into());
    }
    for pct in [settings.kr_limit_offset_pct, settings.kr_limit_offset_leverage_pct] {
        if !(pct > 0.0 && pct < 30.0) {
            return Err("국장 지정가 여유는 0 초과 30 미만이어야 합니다".into());
        }
    }
    if !(settings.us.monthly_base_usd.is_finite() && settings.us.monthly_base_usd >= 0.0) {
        return Err("미장 월 손실 기준 금액은 0 이상이어야 합니다".into());
    }
    normalize_mapping_codes(&mut settings)?;
    save_keeping_enabled(dir, settings, kr_live_running).map_err(|e| format!("설정을 저장하지 못했습니다: {e:#}"))
}

/// 위험 한도는 모든 엔진(시장 × 모의·실전) 설정을 본다.
fn validate_risk(settings: &Settings) -> Result<(), String> {
    let (kr, us, btc, btc_us) = (&settings.engines, &settings.us.engines, &settings.btc.engines, &settings.btc_us.engines);
    for (market, mode, r) in [
        ("국장", "모의 투자", &kr.paper.risk),
        ("국장", "실전 투자", &kr.live.risk),
        ("미장", "모의 투자", &us.paper.risk),
        ("미장", "실전 투자", &us.live.risk),
        ("비트코인", "실전 투자", &btc.live.risk),
        ("비트코인 ETF", "모의 투자", &btc_us.paper.risk),
        ("비트코인 ETF", "실전 투자", &btc_us.live.risk),
    ] {
        if market == "국장" && (!(0.0..=1.0).contains(&r.shadow_min_gap) || r.shadow_hold_minutes == 0) {
            return Err(format!("국장 {mode} 회고 보유 시간은 1분 이상, 확률 차이는 0~1이어야 합니다."));
        }
        let pcts = [r.per_trade_stop_pct, r.daily_loss_pct, r.invalidation_move_pct, r.sideways_invalidation_pct, r.monthly_loss_pct];
        if pcts.iter().any(|p| !(*p > 0.0)) || r.max_entries_per_day == 0 || r.buy_retry_cooldown_min == 0 || r.invalidation_confirm_bars == 0 {
            return Err(format!("{market} {mode} 위험 한도는 0보다 커야 합니다. {market} 화면의 설정에서 ‘{mode}’ 탭을 확인하세요."));
        }
    }
    if [kr, us, btc, btc_us].iter().any(|e| e.paper.monthly_target_pct < 0.0 || e.live.monthly_target_pct < 0.0) {
        return Err("월 목표 수익률은 0 이상이어야 합니다".into());
    }
    if settings.pending_ticks == 0 || settings.sell_fail_alert == 0 {
        return Err("위험 한도는 0보다 커야 합니다".into());
    }
    Ok(())
}

fn normalize_mapping_codes(settings: &mut Settings) -> Result<(), String> {
    for (market, label) in [(Market::Kr, "국장"), (Market::Us, "미장"), (Market::Btc, "비트코인"), (Market::BtcUs, "비트코인 ETF")] {
        let engines = settings.engines_mut(market);
        for (mode, engine) in [("모의 투자", &mut engines.paper), ("실전 투자", &mut engines.live)] {
            for (regime, instrument) in [
                ("상승", &mut engine.mapping.up),
                ("하락", &mut engine.mapping.down),
                ("횡보", &mut engine.mapping.sideways),
            ] {
                let code = instrument.code.trim();
                let valid = match market {
                    Market::Kr => {
                        let code_body = if code.len() == 7 { code.strip_prefix('Q').unwrap_or(code) } else { code };
                        code_body.len() == 6 && code_body.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
                    }
                    Market::Us | Market::BtcUs => !code.is_empty(),
                    Market::Btc => code == crate::upbit::BTC_MARKET,
                };
                if !valid {
                    let hint = match market {
                        Market::Kr => "숫자·영문 대문자 6자리 또는 Q로 시작하는 ETN 코드를 입력하세요",
                        Market::Us | Market::BtcUs => "코드를 입력하세요",
                        Market::Btc => "KRW-BTC만 거래합니다",
                    };
                    return Err(format!("{label} {mode} {regime} 종목 코드가 잘못되었습니다. {hint}"));
                }
                if code.len() != instrument.code.len() {
                    instrument.code = code.to_owned();
                }
            }
        }
    }
    Ok(())
}

/// 이전 증권사·계좌의 토스 장부가 남으면 나중에 직접 보유분을 엔진 보유로 보고 팔 수 있어 치워 둔다.
fn set_toss_ledger_aside(root: &Path, market: Market) -> std::io::Result<()> {
    let ledger = crate::storage::engine_dir_in(root, market, TradingMode::Live).join("toss_ledger.json");
    if ledger.exists() {
        std::fs::rename(&ledger, ledger.with_file_name("toss_ledger.before-switch.json"))?;
    }
    Ok(())
}

/// 엔진 켜기·끄기는 `set_engine_enabled`만 바꾼다. 화면이 들고 있던 오래된 값으로 덮지 않는다.
fn save_keeping_enabled(dir: &Path, mut settings: Settings, kr_live_running: bool) -> anyhow::Result<()> {
    let cur = config::load_settings(dir)?;
    if cur.kr_live_broker != settings.kr_live_broker {
        if cur.engines.live.enabled || kr_live_running {
            anyhow::bail!("국장 실전 엔진을 끈 뒤 증권사를 바꾸세요. 바꾸기 전 증권사에 남은 보유분은 직접 정리해야 합니다");
        }
        set_toss_ledger_aside(dir, Market::Kr)?;
    }
    let order = |s: &Settings| (s.kr_live_order, s.kr_limit_offset_pct, s.kr_limit_offset_leverage_pct);
    if order(&cur) != order(&settings) && (cur.engines.live.enabled || kr_live_running) {
        anyhow::bail!("국장 실전 엔진을 끈 뒤 매수 주문 방식·지정가 여유를 바꾸세요");
    }
    // 미장·비트코인 월 평가액은 기준 금액 + 이번 달 손익이라, 기준 금액을 바꾸면 월 기준도 그 시점으로 다시 잡는다.
    for (market, before, after) in [
        (Market::Us, cur.us.monthly_base_usd, settings.us.monthly_base_usd),
        (Market::Btc, cur.btc.monthly_base, settings.btc.monthly_base),
        (Market::BtcUs, cur.btc_us.monthly_base, settings.btc_us.monthly_base),
    ] {
        if before == after {
            continue;
        }
        let edir = crate::storage::engine_dir_in(dir, market, TradingMode::Live);
        let mut st = config::load_state(&edir)?;
        if st.monthly_baseline.take().is_some() {
            config::save_state(&edir, &st)?;
        }
    }
    for market in Market::ALL {
        let (from, to) = (cur.for_market(market).engines, settings.engines_mut(market));
        to.paper.enabled = from.paper.enabled;
        to.live.enabled = from.live.enabled;
    }
    config::save_settings(dir, &settings)
}

fn validate_credentials(app_key: &str, app_secret: &str, account_no: &str) -> Result<(), String> {
    if app_key.trim().is_empty() || app_secret.trim().is_empty() {
        return Err("앱 키와 앱 시크릿을 입력하세요".into());
    }
    let ok = account_no.split_once('-').is_some_and(|(a, b)| {
        a.len() == 8 && b.len() == 2 && (a.chars().chain(b.chars())).all(|c| c.is_ascii_digit())
    });
    if !ok {
        return Err("계좌번호는 8자리-2자리 숫자(예: 12345678-01) 형식이어야 합니다".into());
    }
    Ok(())
}

/// 모드별 키 하나(키체인 묶음 항목 안)에만 저장한다. 값은 로그·반환에 쓰지 않는다.
#[tauri::command]
pub fn save_kis_credentials(mode: TradingMode, app_key: String, app_secret: String, account_no: String) -> Result<(), String> {
    store_credentials(&Keychain, &engine_dir(Market::Kr, mode), mode, &app_key, &app_secret, &account_no)
}

/// 키체인 `toss` 항목에 저장하고 예전 키로 받은 토큰을 지운다. 값은 로그·반환에 쓰지 않는다.
#[tauri::command]
pub fn save_toss_credentials(client_id: String, client_secret: String, account_no: String, engines: State<Shared>) -> Result<(), String> {
    // 실행 중인 엔진은 공유 인증에 예전 키를 들고 있어, 새 키는 토스 엔진을 모두 끈 뒤에만 받는다.
    if engines.lock().unwrap().toss.as_ref().and_then(std::sync::Weak::upgrade).is_some() {
        return Err("토스를 쓰는 엔진(미장·토스 국장 실전)을 모두 끈 뒤 키를 바꾸세요".into());
    }
    store_toss_credentials(&Keychain, &data_dir(), &client_id, &client_secret, &account_no)
}

fn store_toss_credentials(store: &dyn KeyStore, root: &Path, client_id: &str, client_secret: &str, account_no: &str) -> Result<(), String> {
    if client_id.trim().is_empty() || client_secret.trim().is_empty() {
        return Err("클라이언트 ID와 시크릿을 입력하세요".into());
    }
    if !account_no.chars().any(|c| c.is_ascii_digit()) || account_no.chars().any(|c| !(c.is_ascii_digit() || c == '-' || c == ' ')) {
        return Err("토스 계좌번호는 숫자와 하이픈(-)으로 입력하세요".into());
    }
    let bundle = crate::toss::TossCredentials { client_id: client_id.trim().into(), client_secret: client_secret.trim().into(), account_no: account_no.trim().into() };
    let prev = crate::toss::load_credentials(store).ok().flatten();
    crate::toss::save_credentials(store, &bundle).map_err(|e| format!("키체인 저장 실패(토스): {e:#}"))?;
    if prev.is_some_and(|p| p.account_no != bundle.account_no) {
        for market in [Market::Kr, Market::Us, Market::BtcUs] {
            set_toss_ledger_aside(root, market).map_err(|e| format!("키는 저장했지만 이전 계좌 장부를 치우지 못했습니다(toss_ledger.json): {e}"))?;
        }
    }
    match std::fs::remove_file(crate::toss::token_path(root)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("키는 저장했지만 예전 토큰을 지우지 못했습니다(toss_token.json): {e}")),
        _ => Ok(()),
    }
}

/// 키체인 `upbit` 항목에 저장한다. 실행 중인 비트코인 엔진은 다시 켤 때 새 키를 쓴다. 값은 로그·반환에 쓰지 않는다.
#[tauri::command]
pub fn save_upbit_credentials(access_key: String, secret_key: String) -> Result<(), String> {
    store_upbit_credentials(&Keychain, &access_key, &secret_key)
}

fn store_upbit_credentials(store: &dyn KeyStore, access_key: &str, secret_key: &str) -> Result<(), String> {
    if access_key.trim().is_empty() || secret_key.trim().is_empty() {
        return Err("업비트 Access Key와 Secret Key를 입력하세요".into());
    }
    let c = crate::upbit::UpbitCredentials { access_key: access_key.trim().into(), secret_key: secret_key.trim().into() };
    crate::upbit::save_credentials(store, &c).map_err(|e| format!("키체인 저장 실패(업비트): {e:#}"))
}

/// 비우고 저장하면 Slack 알림을 끈다.
#[tauri::command]
pub fn save_slack_webhook(url: String) -> Result<(), String> {
    let url = url.trim();
    let saved = if url.is_empty() {
        Keychain.delete(crate::slack::WEBHOOK_KEY)
            .or_else(|e| if matches!(e.downcast_ref(), Some(keyring::Error::NoEntry)) { Ok(()) } else { Err(e) })
    } else {
        crate::slack::validate_webhook(url)?;
        Keychain.set(crate::slack::WEBHOOK_KEY, url)
    };
    saved.map_err(|e| format!("키체인 저장 실패(Slack): {e:#}"))
}

#[tauri::command]
pub fn get_slack_webhook_set() -> Result<bool, String> {
    crate::slack::webhook().map(|url| url.is_some()).map_err(|e| format!("키체인 읽기 실패(Slack): {e:#}"))
}

#[tauri::command]
pub async fn send_slack_test() -> Result<(), String> {
    crate::slack::send_now("[Stock Daytrader] 테스트 알림입니다").await
}

/// 키를 바꾸면 예전 키로 받은 토큰(`kis_token.json`)도 지워 연결 확인·주문이 새 키로 다시 인증하게 한다.
fn store_credentials(store: &dyn KeyStore, edir: &Path, mode: TradingMode, app_key: &str, app_secret: &str, account_no: &str) -> Result<(), String> {
    validate_credentials(app_key, app_secret, account_no)?;
    let bundle = KisCredentials { app_key: app_key.trim().into(), app_secret: app_secret.trim().into(), account_no: account_no.trim().into() };
    save_credentials(store, mode, &bundle).map_err(|e| format!("키체인 저장 실패({}): {e:#}", crate::kis::mode_account(mode)))?;
    match std::fs::remove_file(edir.join("kis_token.json")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("키는 저장했지만 예전 토큰을 지우지 못했습니다(kis_token.json): {e}")),
        _ => Ok(()),
    }
}

fn held(balance: Option<&Balance>) -> Option<Vec<Position>> {
    balance.map(|b| b.positions.iter().filter(|p| p.qty > 0).cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_keeps_only_positions_with_qty() {
        let position = |code: &str, qty: u64| Position { code: code.into(), name: String::new(), qty: qty.into(), avg_price: 100.0, current_price: 110.0, eval_krw: 110.0 * qty as f64 };
        let balance = Balance { positions: vec![position("A", 3), position("B", 0)], cash_krw: 0.0, total_eval_krw: 0.0, fx_krw: None, engine_only: false };
        assert_eq!(held(Some(&balance)).unwrap().iter().map(|p| p.code.as_str()).collect::<Vec<_>>(), ["A"]);
        assert!(held(None).is_none(), "잔고를 모르면 빈 목록과 구분한다");
    }

    #[test]
    fn balance_request_refused_when_engine_off() {
        let mut engines = EngineManager::default();
        assert_eq!(balance_handle(&engines, (Market::Kr, TradingMode::Paper)).err().as_deref(), Some("엔진 꺼짐"));
        let (requests, _rx) = tokio::sync::mpsc::unbounded_channel();
        engines.handles.insert((Market::Kr, TradingMode::Paper), EngineHandle {
            view: Default::default(),
            requests,
            status: EngineStatus::Starting,
        });
        assert_eq!(balance_handle(&engines, (Market::Kr, TradingMode::Paper)).err().as_deref(), Some("엔진 꺼짐"));
        engines.handles.get_mut(&(Market::Kr, TradingMode::Paper)).unwrap().status = EngineStatus::Running;
        assert!(balance_handle(&engines, (Market::Kr, TradingMode::Paper)).is_ok());
    }
    use crate::journal::tests::record;

    #[test]
    fn budget_note_shows_setting_and_pnl_only_when_they_differ() {
        assert_eq!(budget_note(Market::Kr, 1_020_000, 1_000_000), "투입금 1,020,000원 (설정 1,000,000원, 누적 손익 +20,000원)");
        assert_eq!(budget_note(Market::Us, 75, 75), "투입금 $75.00");
    }

    use crate::judgment::Regime;
    use crate::vote::{Decision, RestReason};

    #[test]
    fn sideways_rest_survives_settings_save() {
        let dir = tempfile::tempdir().unwrap();
        let mut document = serde_json::to_value(Settings::default()).unwrap();
        document["engines"]["paper"]["rest_on_sideways"] = true.into();
        document["us"]["engines"]["live"]["daily_budget_krw"] = 123.into();
        save_settings_at(dir.path(), serde_json::from_value(document).unwrap(), false).unwrap();
        let saved = serde_json::to_value(config::load_settings(dir.path()).unwrap()).unwrap();
        assert_eq!(saved["engines"]["paper"]["rest_on_sideways"], true);
        assert_eq!(saved["us"]["engines"]["live"]["daily_budget_krw"], 123);
    }

    #[test]
    fn rows_have_pnl_pct_and_rest_label() {
        let d = |n| NaiveDate::from_ymd_opt(2026, 11, n).unwrap();
        let mut trade = record(d(27), Some(Regime::Up), vec![]);
        trade.realized_pnl_krw = 4_000.0;
        let mut rest = record(d(28), None, vec![]);
        rest.plan.decision = Decision::Rest { reason: RestReason::LowShare { share: 0.52 } };
        rest.realized_pnl_krw = 0.0;
        let rows = dashboard_rows_from_journal(&[trade, rest]);
        assert_eq!(rows[1].pnl_pct, Some(0.4));
        assert_eq!(rows[1].hit, Some(true));
        assert!(rows[0].label.contains("쉼") && rows[0].label.contains("52%"));
        assert_eq!(rows[0].hit, None);
        assert_eq!(rows[0].date, d(28));
    }

    #[test]
    fn month_summary_counts_only_current_mode() {
        let d = |n| NaiveDate::from_ymd_opt(2026, 12, n).unwrap();
        let mut live = record(d(1), None, vec![]);
        live.mode = TradingMode::Live;
        live.realized_pnl_krw = 5_000.0;
        let paper = record(d(2), None, vec![]); // Paper 10_000
        let base = |mode| config::MonthlyBaseline { month: "2026-12".into(), value_krw: 1_000_000.0, mode };
        assert_eq!(month_summary(&[live.clone(), paper.clone()], Some(&base(TradingMode::Live)), "2026-12", TradingMode::Live), (Some(1_005_000.0), Some(0.5)));
        assert_eq!(month_summary(&[live, paper], Some(&base(TradingMode::Paper)), "2026-12", TradingMode::Live), (None, None));
    }

    #[test]
    fn resume_refused_in_live_mode() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let h = EngineHandle { view: Default::default(), requests: tx, status: EngineStatus::Running };
        h.view.lock().unwrap().mode = Some(TradingMode::Live);
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        assert_eq!(rt.block_on(resume_now(&h)), Err("실전 모드에서는 사용할 수 없습니다".to_string()));
        assert!(rx.try_recv().is_err(), "실전이면 런타임에 요청을 보내지 않는다");
    }

    #[test]
    fn settings_accept_and_trim_domestic_stock_and_etn_codes() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::default();
        settings.engines.paper.mapping.up.code = " 0080G0 ".into();
        settings.engines.live.mapping.down.code = " Q500001 ".into();
        settings.us.engines.paper.mapping.up.code = " TQQQ ".into();

        save_settings_at(dir.path(), settings, false).unwrap();
        let saved = config::load_settings(dir.path()).unwrap();
        assert_eq!(saved.engines.paper.mapping.up.code, "0080G0");
        assert_eq!(saved.engines.live.mapping.down.code, "Q500001");
        assert_eq!(saved.us.engines.paper.mapping.up.code, "TQQQ");
    }

    #[test]
    fn invalid_codes_report_input_errors_without_writing_settings() {
        for (market, code) in [(Market::Kr, "00 0G0"), (Market::Kr, "A123456"), (Market::Us, " ")] {
            let dir = tempfile::tempdir().unwrap();
            let mut settings = Settings::default();
            settings.engines_mut(market).live.mapping.sideways.code = code.into();
            let error = save_settings_at(dir.path(), settings, false).unwrap_err();
            assert!(error.contains("실전 투자 횡보 종목 코드"), "{error}");
            assert!(!error.starts_with("설정을 저장하지 못했습니다"), "{error}");
            assert!(!dir.path().join("settings.json").exists());
        }
    }

    #[test]
    fn kr_live_broker_changes_only_while_engine_off() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        s.engines.live.enabled = true;
        config::save_settings(dir.path(), &s).unwrap();
        s.kr_live_broker = config::BrokerKind::Toss;
        let error = save_settings_at(dir.path(), s.clone(), false).unwrap_err();
        assert!(error.contains("국장 실전 엔진을 끈 뒤"), "{error}");
        let mut cur = config::load_settings(dir.path()).unwrap();
        cur.engines.live.enabled = false;
        config::save_settings(dir.path(), &cur).unwrap();
        assert!(save_settings_at(dir.path(), s.clone(), true).is_err(), "꺼짐으로 저장됐어도 아직 정리 중이면 바꾸지 못한다");
        save_settings_at(dir.path(), s, false).unwrap();
        assert_eq!(config::load_settings(dir.path()).unwrap().kr_live_broker, config::BrokerKind::Toss);
    }

    #[test]
    fn kr_live_order_changes_only_while_engine_off() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Settings::default();
        s.engines.live.enabled = true;
        config::save_settings(dir.path(), &s).unwrap();
        let offset = Settings { kr_limit_offset_pct: 0.4, ..s.clone() };
        assert!(save_settings_at(dir.path(), offset, false).is_err(), "켜져 있으면 지정가 여유도 못 바꾼다");
        s.kr_live_order = config::OrderKind::Limit;
        let error = save_settings_at(dir.path(), s.clone(), false).unwrap_err();
        assert!(error.contains("국장 실전 엔진을 끈 뒤"), "{error}");
        let mut cur = config::load_settings(dir.path()).unwrap();
        cur.engines.live.enabled = false;
        config::save_settings(dir.path(), &cur).unwrap();
        save_settings_at(dir.path(), s, false).unwrap();
        assert_eq!(config::load_settings(dir.path()).unwrap().kr_live_order, config::OrderKind::Limit);
    }

    #[test]
    fn switching_kr_live_broker_sets_toss_ledger_aside() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = crate::storage::engine_dir_in(dir.path(), Market::Kr, TradingMode::Live).join("toss_ledger.json");
        crate::storage::write_json_atomic(&ledger, &serde_json::json!({"orders": [], "lots": {"122630": {"qty": 10, "avg_price": 20000.0}}})).unwrap();
        let mut s = Settings::default();
        save_settings_at(dir.path(), s.clone(), false).unwrap();
        assert!(ledger.exists(), "증권사를 그대로 두면 장부를 건드리지 않는다");
        s.kr_live_broker = config::BrokerKind::Toss;
        save_settings_at(dir.path(), s, false).unwrap();
        assert!(!ledger.exists(), "증권사를 바꾸면 이전 장부로 남의 보유분을 이월로 팔지 않게 치운다");
        assert!(ledger.with_file_name("toss_ledger.before-switch.json").exists(), "치운 장부는 지우지 않고 남긴다");
    }

    #[test]
    fn changing_us_monthly_base_resets_us_month_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let edir = crate::storage::engine_dir_in(dir.path(), Market::Us, TradingMode::Live);
        let baseline = |d: &Path| config::load_state(d).unwrap().monthly_baseline;
        let mut st = config::load_state(&edir).unwrap();
        st.monthly_baseline = Some(config::MonthlyBaseline { month: "2026-12".into(), value_krw: 100.0, mode: TradingMode::Live });
        config::save_state(&edir, &st).unwrap();
        let mut s = Settings::default();
        save_settings_at(dir.path(), s.clone(), false).unwrap();
        assert!(baseline(&edir).is_some(), "기준 금액이 그대로면 월 기준을 유지한다");
        s.us.monthly_base_usd = 200.0;
        save_settings_at(dir.path(), s, false).unwrap();
        assert!(baseline(&edir).is_none(), "기준 금액을 바꾸면 다음 계획에서 월 기준을 다시 잡는다");
    }

    #[test]
    fn risk_validation_covers_every_engine() {
        assert_eq!(validate_risk(&Settings::default()), Ok(()));
        let mut s = Settings::default();
        s.us.engines.live.risk.max_entries_per_day = 0;
        let error = validate_risk(&s).unwrap_err();
        assert!(error.contains("미장 화면") && error.contains("실전 투자"));
        let mut s = Settings::default();
        s.engines.paper.risk.daily_loss_pct = 0.0;
        assert!(validate_risk(&s).is_err(), "국장 모의 엔진의 위험 한도도 검증한다");
    }

    #[test]
    fn rejects_negative_monthly_target() {
        let mut s = Settings::default();
        s.btc.engines.paper.monthly_target_pct = -1.0;
        assert!(validate_risk(&s).is_err());
    }

    #[test]
    fn rejects_invalid_shadow_settings() {
        let mut s = Settings::default();
        s.engines.live.risk.shadow_min_gap = 1.1;
        assert!(validate_risk(&s).is_err());
        s.engines.live.risk.shadow_min_gap = 0.0;
        s.engines.live.risk.shadow_hold_minutes = 0;
        assert!(validate_risk(&s).is_err());
    }

    #[test]
    fn times_validation() {
        let ok = Settings::default().times;
        assert_eq!(validate_times(&ok), Ok(()));
        let swapped = config::Times { midday_plan: "12:40".into(), ..ok.clone() };
        assert!(validate_times(&swapped).is_err(), "오후 계획이 판단 마감보다 이르면 거부");
        let bad = config::Times { day_close: "25:00".into(), ..ok };
        assert!(validate_times(&bad).is_err(), "읽을 수 없는 시각은 거부");
    }

    struct Mem(std::cell::RefCell<std::collections::HashMap<String, String>>);
    impl KeyStore for Mem {
        fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
            Ok(self.0.borrow().get(key).cloned())
        }
        fn set(&self, key: &str, value: &str) -> anyhow::Result<()> {
            self.0.borrow_mut().insert(key.into(), value.into());
            Ok(())
        }
        fn delete(&self, key: &str) -> anyhow::Result<()> {
            self.0.borrow_mut().remove(key);
            Ok(())
        }
    }

    #[test]
    fn new_toss_account_sets_toss_ledgers_aside() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mem(Default::default());
        let ledgers = [Market::Kr, Market::Us].map(|m| crate::storage::engine_dir_in(dir.path(), m, TradingMode::Live).join("toss_ledger.json"));
        assert_eq!(store_toss_credentials(&store, dir.path(), "id", "secret", "111-22"), Ok(()));
        for l in &ledgers {
            std::fs::create_dir_all(l.parent().unwrap()).unwrap();
            std::fs::write(l, "{}").unwrap();
        }
        assert_eq!(store_toss_credentials(&store, dir.path(), "id2", "secret2", "111-22"), Ok(()));
        assert!(ledgers.iter().all(|l| l.exists()), "같은 계좌면 장부를 둔다");
        assert_eq!(store_toss_credentials(&store, dir.path(), "id2", "secret2", "333-44"), Ok(()));
        for l in &ledgers {
            assert!(!l.exists(), "다른 계좌의 장부로 직접 보유분을 팔지 않게 치운다");
            assert!(l.with_file_name("toss_ledger.before-switch.json").exists());
        }
    }

    #[test]
    fn new_credentials_clear_cached_token() {
        let dir = tempfile::tempdir().unwrap();
        let store = Mem(Default::default());
        std::fs::write(dir.path().join("kis_token.json"), "{}").unwrap();
        assert!(store_credentials(&store, dir.path(), TradingMode::Live, "k", "s", "1234").is_err());
        assert!(dir.path().join("kis_token.json").exists(), "잘못된 키는 저장하지 않고 토큰도 둔다");
        assert_eq!(store_credentials(&store, dir.path(), TradingMode::Live, "k", "s", "12345678-01"), Ok(()));
        assert_eq!(load_credentials(&store, TradingMode::Live).unwrap().unwrap().app_key, "k");
        assert!(!dir.path().join("kis_token.json").exists(), "예전 키로 받은 토큰을 지운다");
        assert_eq!(store_credentials(&store, dir.path(), TradingMode::Live, "k", "s", "12345678-01"), Ok(()), "토큰이 없어도 성공");
    }

    #[test]
    fn credentials_validation() {
        assert!(validate_credentials("k", "s", "12345678-01").is_ok());
        assert!(validate_credentials("k", "s", "1234567801").is_err());
        assert!(validate_credentials("k", " ", "12345678-01").is_err());
    }
}
