use crate::quantity::Quantity;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveTime};
use serde::Serialize;
use tauri::AppHandle;
use tokio::sync::{mpsc, oneshot};

use crate::broker::{Balance, Broker, Fill, Position, Rejected, Side};
use crate::clock::{now_kst, parse_hm};
use crate::config::{self, Instrument, RiskSettings, Market, MonthlyBaseline, Settings, TradingMode};
use crate::events::{self, Event, Level};
use crate::journal::MiddayOutcome;
use crate::judgment::{load_judgments, load_midday_judgments, regime_ko, Judgment, Regime};
use crate::risk::{exit_ko, monthly_halt, DayTimes, ExitReason, Holding};
use crate::scoring::{actual_regime, rolling_scores};
use crate::session::{Action, DayPlan, DaySession, ReplanRefusal};
use crate::strategy::{Bar, StrategyKind};
use crate::vote::{decide, rest_ko, Decision, RestReason};
use crate::{context, journal, storage};

/// 벽시계를 다시 읽는 간격
const WALL_STEP: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupMode {
    Normal,
    ExitOnly,
    Idle,
}

/// 계획 시각 정각까지는 제때 계획할 수 있으므로 Normal이다.
pub fn startup_mode(now: NaiveTime, has_carryover: bool, t: &DayTimes, plan_time: NaiveTime) -> StartupMode {
    if now <= plan_time {
        StartupMode::Normal
    } else if now < t.force_close || has_carryover {
        StartupMode::ExitOnly
    } else {
        StartupMode::Idle
    }
}

/// 정오 자동 재계획을 해도 되는 날인지(설계 4.4의 6~8항). 안 되면 사유.
/// `daily_loss_krw`는 일일 손실 한도 금액(양수). 오늘 실현 손익이 이미 그 아래면 오후에도 거래할 수 없다.
/// 판단 틀림으로 오전이 끝났지만 정오 재판단에서 재개될 수 있는 상태인가.
fn awaiting_midday(ended: Option<ExitReason>, eligible: bool, midday_done: bool, now: NaiveTime, midday_plan: NaiveTime) -> bool {
    ended == Some(ExitReason::Invalidated) && eligible && !midday_done && now < midday_plan
}

pub fn midday_eligible(
    ended: Option<ExitReason>,
    morning: &Decision,
    startup: StartupMode,
    halted: bool,
    stopped_by_user: bool,
    realized_pnl: f64,
    daily_loss_krw: f64,
) -> Result<(), String> {
    if startup == StartupMode::ExitOnly {
        return Err("늦은 시작".into());
    }
    if halted {
        return Err("월 손실 한도로 정지".into());
    }
    if stopped_by_user || ended == Some(ExitReason::UserStop) {
        return Err(exit_ko(ExitReason::UserStop).into());
    }
    if ended == Some(ExitReason::DailyLossLimit) || (daily_loss_krw > 0.0 && realized_pnl <= -daily_loss_krw) {
        return Err(exit_ko(ExitReason::DailyLossLimit).into());
    }
    match morning {
        Decision::Trade { .. } | Decision::Rest { reason: RestReason::NoJudgments | RestReason::LowShare { .. } | RestReason::WeakEvidence { .. } | RestReason::RegimeRest { .. } } => Ok(()),
        Decision::Rest { reason } => Err(format!("오전 쉼({reason:?})")),
    }
}

/// 대시보드 분봉 그래프의 가로 기준선
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChartLine {
    pub label: String,
    pub price: f64,
}

/// 오늘 받고 있는 종목의 분봉·기준선·체결. updated_at이 지금과 멀면 엔진이 멈춘 것이다.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChartView {
    pub code: String,
    /// 설정의 종목명, 없으면 분봉 응답의 종목명. 둘 다 없으면 빈 값
    pub name: String,
    pub updated_at: NaiveTime,
    pub bars: Vec<Bar>,
    pub lines: Vec<ChartLine>,
    pub fills: Vec<Fill>,
}

fn chart_lines(strategy: Option<&StrategyKind>, day_open: Option<f64>, holding: Option<&Holding>, stop_pct: f64) -> Vec<ChartLine> {
    let line = |label: &str, price: f64| ChartLine { label: label.into(), price };
    let mut lines = Vec::new();
    if let (Some(StrategyKind::RangeRevert { band_pct }), Some(open)) = (strategy, day_open) {
        lines.push(line("매수 기준", open * (1.0 - band_pct / 100.0)));
        lines.push(line("매도 기준", open));
    }
    if let Some(h) = holding {
        // risk.rs의 손절 판정과 같은 식
        lines.push(line("손절선", h.entry_price * (100.0 - stop_pct) / 100.0));
    }
    lines
}

/// risk.rs의 트레일링 스톱 판정과 같은 식. 시작 전에는 선이 없다.
fn trailing_line(peak: Option<f64>, h: &Holding, risk: &RiskSettings) -> Option<ChartLine> {
    let peak = peak.filter(|p| p * 100.0 >= h.entry_price * (100.0 + risk.trailing_start_pct))?;
    Some(ChartLine { label: "익절선".into(), price: peak * (100.0 - risk.trailing_pct) / 100.0 })
}

/// 화면(Task 11)이 읽는 오늘 상태
#[derive(Debug, Clone, Default, Serialize)]
pub struct RuntimeView {
    /// 실행 중인 KIS 클라이언트의 모드. 런타임이 시작되지 않았으면 None.
    pub mode: Option<TradingMode>,
    pub plan: Option<DayPlan>,
    pub monthly_loss_notice: Option<String>,
    pub status: String,
    pub unrealized_pct: Option<f64>,
    pub last_error: Option<String>,
    /// last_error가 브로커·시세 조회 오류면 true. 그런 오류 없이 틱을 마치면 지운다.
    #[serde(skip)]
    pub(crate) last_error_broker: bool,
    #[serde(skip)]
    pub(crate) broker_errors: u64,
    /// 오후 계획(정오 재판단·수동 재개) 요약
    pub afternoon: Option<String>,
    pub can_resume: bool,
    pub resume_block: Option<String>,
    /// 오늘 정오 상황 파일을 쓸 자격이 있는지(다른 엔진이 작성자를 정할 때 본다)
    pub midday_eligible: bool,
    pub api_latency_ms: Option<u64>,
    pub broker_ok: Option<bool>,
    pub market_data_ok: Option<bool>,
    pub chart: Option<ChartView>,
    #[serde(skip)]
    pub(crate) balance: Option<(Instant, Result<Balance, String>)>,
    #[serde(skip)]
    pub(crate) balance_refresh_pending: bool,
    #[serde(skip)]
    pub day_record: Option<journal::DayRecord>,
}

/// 엔진 하나만 쓰는 공유 컨텍스트 파일
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextWrite {
    /// 15:30 context/latest.json
    Latest,
    /// 12:00 context/midday.json
    Midday,
}

pub type ResumeReply = oneshot::Sender<Result<String, String>>;
pub type BalanceReply = oneshot::Sender<Result<Balance, String>>;
/// 장 밖 종료면 남은 보유분 경고를, 장중이면 None(정리 후 종료)을 돌려준다.
pub type ShutdownReply = oneshot::Sender<Option<String>>;

/// 화면에서 런타임으로 보내는 요청
pub enum Request {
    /// 오늘 중지
    Stop,
    /// 모의 전용 거래 재개. 런타임의 처리 결과를 돌려준다.
    Resume(ResumeReply),
    /// 엔진 끄기. 장중이면 오늘 중지처럼 정리한 뒤 끝내고, 장 밖이면 바로 끝낸다.
    Shutdown(ShutdownReply),
    /// 대시보드는 응답을 기다리지 않고 잔고 캐시 갱신만 예약한다.
    Balance(Option<BalanceReply>),
}

async fn reply_balance<B: Broker>(
    broker: &B,
    view: &Mutex<RuntimeView>,
    dir: &Path,
    reply: Option<BalanceReply>,
) {
    if reply.as_ref().is_some_and(oneshot::Sender::is_closed) {
        return;
    }
    let cached = view.lock().unwrap().cached_balance().cloned();
    let result = if let Some(result) = cached {
        result
    } else {
        let result = broker.balance().await.map_err(|e| format!("잔고 조회 실패: {e:#}"));
        if let Err(msg) = &result {
            record_event(dir, Level::Error, "Broker API", msg, None);
        }
        let mut view = view.lock().unwrap();
        view.api_latency_ms = broker.api_latency_ms();
        view.broker_ok = Some(result.is_ok());
        view.balance = Some((Instant::now(), result.clone()));
        result
    };
    if let Some(reply) = reply {
        let _ = reply.send(result);
    } else {
        view.lock().unwrap().balance_refresh_pending = false;
    }
}

impl RuntimeView {
    pub(crate) fn cached_balance(&self) -> Option<&Result<Balance, String>> {
        self.balance.as_ref()
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(30))
            .map(|(_, result)| result)
    }
}

pub(crate) fn record_event(dir: &Path, level: Level, service: &str, message: &str, detail: Option<String>) {
    events::append(dir, &Event {
        at: now_kst(),
        level,
        service: service.into(),
        message: message.into(),
        detail,
    });
}

/// 오늘 거래가 돌지 않는 동안 온 요청. 중지는 버리고(기존 동작) 재개는 거절한다. 종료 요청이면 그 응답 채널을 돌려준다.
async fn idle_request<B: Broker>(r: Request, broker: &B, view: &Mutex<RuntimeView>, dir: &Path) -> Option<ShutdownReply> {
    match r {
        Request::Resume(reply) => {
            let _ = reply.send(Err("지금은 자동매매가 오늘 거래를 진행하고 있지 않습니다".into()));
            None
        }
        Request::Stop => None,
        Request::Shutdown(reply) => {
            record_event(dir, Level::Info, "Trading Engine", "장외 엔진 끄기 요청", None);
            Some(reply)
        }
        Request::Balance(reply) => {
            reply_balance(broker, view, dir, reply).await;
            None
        }
    }
}

/// 장 밖에서 끌 때 남은 보유분 경고. 잔고를 못 읽어도 경고한다.
async fn holdings_warning<B: Broker>(broker: &B) -> Option<String> {
    match broker.positions().await {
        Ok(p) => {
            let held: Vec<String> = p.iter().filter(|p| p.qty > 0).map(|p| format!("{} {}주", p.code, p.qty)).collect();
            (!held.is_empty()).then(|| format!("보유분이 남아 있습니다({}). 엔진을 다시 켜면 이월분으로 정리합니다", held.join(", ")))
        }
        Err(e) => Some(format!("잔고를 확인하지 못했습니다. 보유분이 있는지 직접 확인하세요: {e:#}")),
    }
}

/// 수동 재개 판정에 쓰는 오늘 상태(설계 4.6)
pub struct ResumeFacts<'a> {
    pub mode: TradingMode,
    pub now: NaiveTime,
    pub times: &'a DayTimes,
    pub startup: StartupMode,
    pub halted: bool,
    pub ended: Option<ExitReason>,
    pub decision: &'a Decision,
    pub holding: bool,
    pub realized_pnl: f64,
    pub daily_loss_krw: f64,
    pub entries: u32,
    pub max_entries: u32,
    pub entries_blocked: bool,
    pub budget_krw: u64,
    pub positions_unknown: bool,
    /// 오늘 월 손실 검사(월 기준 평가액 대조)를 마쳤는지
    pub monthly_checked: bool,
}

/// 보유 중이거나 거래 계획대로 도는 중이면 재개 대상이 아니다(버튼 숨김).
fn trading_now(holding: bool, ended: Option<ExitReason>, decision: &Decision) -> bool {
    holding || (ended.is_none() && matches!(decision, Decision::Trade { .. }))
}

/// Ok(true)면 재개할 수 있고, Ok(false)면 거래 중이라 해당 없음, Err면 막힌 사유.
pub fn resume_allowed(f: &ResumeFacts) -> Result<bool, String> {
    if f.mode != TradingMode::Paper {
        return Err("실전 모드에서는 사용할 수 없습니다".into());
    }
    if f.decision.rested_instrument().is_some() {
        return Err("오전 횡보 판단으로 오늘은 쉽니다".into());
    }
    if trading_now(f.holding, f.ended, f.decision) {
        return Ok(false);
    }
    // 버튼은 진입 시작부터 전량 정리(15:15) 전까지만 보인다(설계 4.6).
    if f.now >= f.times.force_close || f.now < f.times.entry_start {
        return Ok(false);
    }
    // 늦게 켜진 날은 월 손실 점검을 건너뛰었으므로 재개하지 않는다.
    if f.startup == StartupMode::ExitOnly {
        return Err("늦은 시작".into());
    }
    if f.halted {
        return Err("월 손실 한도로 정지".into());
    }
    if !f.monthly_checked {
        return Err("월 손실 검사 미실행".into());
    }
    if f.ended == Some(ExitReason::DailyLossLimit) || (f.daily_loss_krw > 0.0 && f.realized_pnl <= -f.daily_loss_krw) {
        return Err(exit_ko(ExitReason::DailyLossLimit).into());
    }
    if f.entries >= f.max_entries {
        return Err("진입 횟수 소진".into());
    }
    if f.entries_blocked {
        return Err("매수 결과 불명으로 오늘 진입 차단".into());
    }
    if f.budget_krw == 0 {
        return Err("투입금 미설정".into());
    }
    if f.positions_unknown {
        return Err("잔고를 확인하지 못함".into());
    }
    Ok(true)
}

/// 일일 루프. 날마다 설정을 다시 읽고 `run_day`를 실제 시계로 돌린다.
/// `dir`은 엔진 폴더(상태·일지·분봉), `shared_dir`은 그 시장의 판단·컨텍스트 폴더, `settings_dir`은 settings.json 폴더다.
/// 시각·날짜는 모두 `market` 현지 기준이다.
#[allow(clippy::too_many_arguments)]
/// `may_write`는 컨텍스트 파일을 쓸 때마다 지금 이 엔진이 그 파일의 작성자인지 묻는다. 종료 요청을 마치면 돌아온다.
pub async fn run<B: Broker>(
    app: AppHandle,
    broker: B,
    market: Market,
    mode: TradingMode,
    dir: PathBuf,
    shared_dir: PathBuf,
    settings_dir: PathBuf,
    view: Arc<Mutex<RuntimeView>>,
    mut requests: mpsc::UnboundedReceiver<Request>,
    may_write: impl Fn(ContextWrite) -> bool + Sync,
) {
    let notify = |msg: &str| crate::engine::notify(&app, (market, mode), msg);
    let slack = |msg: &str| crate::engine::slack((market, mode), msg);
    let plan_notify = |msg: &str, slack_msg: &str| crate::engine::notify_with_slack(&app, (market, mode), msg, slack_msg);
    let now_local = || market.now();
    loop {
        {
            let mut view = view.lock().unwrap();
            view.last_error = None;
            view.last_error_broker = false;
            view.market_data_ok = None;
            view.chart = None;
        }
        let now = market.now();
        let mut date = now.date_naive();
        let parsed = config::load_settings(&settings_dir).map(|s| s.for_engine(market, mode)).and_then(|s| {
            let times = (parse_hm(&s.times.plan)?, parse_hm(&s.times.day_close)?);
            Ok((s, times))
        });
        match parsed {
            Err(e) => {
                // 설정을 못 읽으면 오늘은 거래하지 않는다.
                notify(&format!("설정을 읽지 못해 오늘은 쉽니다: {e:#}"));
                record_event(&dir, Level::Error, "Scheduler", "설정 조회 실패", Some(format!("{e:#}")));
                view.lock().unwrap().last_error = Some(format!("{e:#}"));
            }
            Ok((settings, (plan, day_close))) if now.time() < day_close || close_pending(&dir, &shared_dir, mode, date) => {
                // 주문은 시작할 때 만든 클라이언트 모드로 나가므로 기록·월 기준도 그 모드를 쓴다.
                let settings = Settings { mode, ..settings };
                while let Some(r) = sleep_until(market.at(date, market.awake_from()), now_local, WALL_STEP, Some(&mut requests)).await {
                    // 장 시작 전 눌린 중지는 버리고, 끄기는 바로 끝낸다
                    if let Some(reply) = idle_request(r, &broker, &view, &dir).await {
                        let _ = reply.send(holdings_warning(&broker).await);
                        return;
                    }
                }
                date = market.now().date_naive(); // 잠자기로 날을 넘겼을 수 있다
                let caffeinate = std::process::Command::new("caffeinate")
                    .args(["-i", "-w", &std::process::id().to_string()])
                    .spawn()
                    .map_err(|e| log::warn!("caffeinate spawn failed: {e}"))
                    .ok();
                let ticks = day_ticks(market.now().time(), plan, market.open(), day_close);
                let shut = run_day(&broker, &settings, &dir, &shared_dir, date, ticks.into_iter(), true, &mut requests, &view, &notify, &plan_notify, &slack, &may_write).await;
                if let Some(mut c) = caffeinate {
                    let _ = c.kill();
                    let _ = c.wait();
                }
                match shut {
                    Ok(true) => return,
                    Ok(false) => {}
                    Err(e) => {
                        notify(&format!("런타임 오류: {e:#}"));
                        record_event(&dir, Level::Error, "Trading Engine", "런타임 오류", Some(format!("{e:#}")));
                        view.lock().unwrap().last_error = Some(format!("{e:#}"));
                    }
                }
            }
            Ok(_) => {}
        }
        while let Some(r) = sleep_until(market.at(date.succ_opt().expect("date in range"), market.awake_from()), now_local, WALL_STEP, Some(&mut requests)).await {
            if let Some(reply) = idle_request(r, &broker, &view, &dir).await {
                let _ = reply.send(holdings_warning(&broker).await);
                return;
            }
        }
    }
}

/// 오늘 일지는 있는데 마감 처리(회고 입력 쓰기)를 못 마친 날인지.
fn close_pending(dir: &Path, shared_dir: &Path, mode: TradingMode, date: NaiveDate) -> bool {
    let ran_today = matches!(journal::load_day(dir, date), Ok(Some(r)) if r.plan.decision != Decision::Rest { reason: RestReason::NotTradingDay });
    let retro = shared_dir.join("context").join("retro").join(format!("{}.json", storage::mode_dir(mode)));
    let written = storage::read_json::<serde_json::Value>(&retro).ok().flatten().is_some_and(|v| v["retro"]["date"] == date.to_string());
    ran_today && !written
}

/// 첫 틱은 계획(늦게 켜졌으면 지금), 그 뒤 장 시작부터 day_close까지 매분.
fn day_ticks(now: NaiveTime, plan: NaiveTime, open: NaiveTime, day_close: NaiveTime) -> Vec<NaiveTime> {
    let first = now.max(plan);
    let mut ticks = vec![first];
    let mut m = open;
    while m <= day_close {
        if m > first {
            ticks.push(m);
        }
        m += chrono::Duration::minutes(1);
    }
    ticks
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_day<B: Broker, N: Fn(&str) + Sync>(
    broker: &B,
    settings: &Settings,
    dir: &Path,
    shared_dir: &Path,
    date: NaiveDate,
    ticks: impl Iterator<Item = NaiveTime> + Send,
    realtime: bool,
    requests: &mut mpsc::UnboundedReceiver<Request>,
    view: &Mutex<RuntimeView>,
    notify: &N,
    plan_notify: &(dyn Fn(&str, &str) + Sync),
    slack: &(dyn Fn(&str) + Sync),
    may_write: &(dyn Fn(ContextWrite) -> bool + Sync),
) -> anyhow::Result<bool> {
    let market = settings.market;
    let at = |date, t| market.at(date, t);
    let mut times = DayTimes::from(&settings.times)?;
    let plan_time = parse_hm(&settings.times.plan)?;
    let day_close = parse_hm(&settings.times.day_close)?;
    let midday_context = parse_hm(&settings.times.midday_context)?;
    let midday_plan = parse_hm(&settings.times.midday_plan)?;
    let midday_deadline = at(date, parse_hm(&settings.times.midday_deadline)?);
    let mut ticks = ticks;
    let Some(first) = ticks.next() else { return Ok(false) };
    while let Some(r) = wait(market, date, first, realtime, requests).await {
        if let Request::Stop = r {
            mark_stopped(dir, date, notify); // 계획 전에 누른 중지는 오늘 쉼으로 반영된다
            break;
        }
        if let Some(reply) = idle_request(r, broker, view, dir).await {
            let _ = reply.send(holdings_warning(broker).await);
            return Ok(true);
        }
    }

    // 휴장일에는 잔고를 읽지 않는다(주말 잔고 조회 오류 알림 방지).
    let trading_day = broker.is_trading_day(date).await;
    match &trading_day {
        Ok(true) => record_event(dir, Level::Info, "Scheduler", "거래일 확인", None),
        Ok(false) => record_event(dir, Level::Info, "Scheduler", "휴장일 확인", None),
        Err(e) => record_event(dir, Level::Error, "Scheduler", "거래일 확인 실패", Some(format!("{e:#}"))),
    }
    // 잔고를 모르면 이월분을 놓치고 같은 종목을 더 살 수 있으므로 신규 진입은 쉬고, 틱마다 다시 읽는다.
    let positions = match trading_day {
        Ok(false) => Ok(vec![]),
        _ => broker.positions().await.map_err(|e| notify(&format!("잔고를 읽지 못해 오늘은 신규 진입 없이 잔고를 다시 조회합니다: {e:#}"))),
    };
    let positions_ok = positions.is_ok();
    let mut carry = positions.ok().and_then(|p| pick_carry(p, settings, notify));
    // 강제 정리 뒤 재시작: 오늘 야간 매수분은 이월분이 아니다. 일지에 없으면(15:31 전에 죽음) 체결로 복구한다.
    let (mut recovered, mut overnight_done) = (None, false);
    if let Some(o) = settings.overnight.as_ref().filter(|o| o.enabled && market == Market::Kr && settings.mode == TradingMode::Live && first >= times.force_close) {
        // 매수 시각 뒤 재시작은 앞 실행의 주문을 모르므로 다시 주문하지 않고 체결만 지켜본다(접수된 주문과 중복 방지).
        overnight_done = parse_hm(&o.buy_time).is_ok_and(|b| first >= b);
        let tonight = match journal::load_day(dir, date) {
            Ok(Some(r)) if r.overnight.is_some() => r.overnight,
            _ => {
                let found = match broker.today_fills().await {
                    Ok(f) => recover_overnight(&f, &o.code, times.force_close),
                    Err(e) => {
                        notify(&format!("체결을 읽지 못해 오늘 야간 매수 여부를 모릅니다: {e:#}"));
                        None
                    }
                };
                if found.is_some() || overnight_done {
                    let (qty, amount) = found.as_ref().map_or((0, 0.0), |r| (r.qty, r.avg_price * r.qty as f64));
                    recovered = Some(OvernightOrder { code: o.code.clone(), order_id: String::new(), qty, filled: qty, amount });
                    overnight_done = true;
                }
                found
            }
        };
        if let (Some(n), Some(p)) = (&tonight, &carry) {
            if n.code == p.code && p.qty == Quantity::from(n.qty) {
                carry = None;
            }
        }
    }

    // 잔고를 모르면 이월분이 있을 수 있다고 보고 정리할 기회를 남긴다.
    let mode = match startup_mode(first, carry.is_some() || !positions_ok, &times, plan_time) {
        // 오늘 돌다가 마감 처리 전에 꺼진 엔진은 정리 모드로 마감만 마친다.
        StartupMode::Idle if close_pending(dir, shared_dir, settings.mode, date) => StartupMode::ExitOnly,
        StartupMode::Idle => return Ok(false),
        mode => mode,
    };

    let deadline = at(date, parse_hm(&settings.times.judge_deadline)?);
    let judgments = load_judgments(shared_dir, date, deadline);
    log::info!("판단 수집: {}개 [{}]", judgments.len(), judgments.iter().map(|j| j.model_id.as_str()).collect::<Vec<_>>().join(", "));
    let settings = &with_plan_budget(settings, dir, date, notify);
    let mut monthly_loss_notice = None;
    let (decision, monthly_checked) = match &trading_day {
        Ok(false) => (Decision::Rest { reason: RestReason::NotTradingDay }, false),
        Err(e) => {
            notify(&format!("휴장일을 확인하지 못해 오늘은 쉽니다: {e:#}"));
            (Decision::Rest { reason: RestReason::DataError }, false)
        }
        Ok(true) if !positions_ok => (Decision::Rest { reason: RestReason::DataError }, false),
        Ok(true) if mode == StartupMode::ExitOnly => (Decision::Rest { reason: RestReason::StartedLate }, false),
        Ok(true) => plan_decision(broker, settings, dir, date, &judgments, notify, &mut monthly_loss_notice).await,
    };
    // 장중 재시작 때도 원래 횡보 쉼과 정오 기록을 이어간다. 세션은 ExitOnly를 유지한다.
    let prior = (matches!(decision, Decision::Rest { reason: RestReason::StartedLate }) && settings.rest_on_sideways())
        .then(|| journal::load_day(dir, date));
    let restored = prior.as_ref().and_then(|r| r.as_ref().ok()?.as_ref())
        .filter(|r| r.plan.decision.rested_instrument().is_some());
    let plan = match restored {
        Some(r) => r.plan.clone(),
        None => with_fraction(broker, settings, plan_for(settings, date, decision)).await,
    };
    let judgments = restored.map_or(judgments, |r| r.judgments.clone());
    let midday_outcome = restored.and_then(|r| r.midday_outcome.clone());
    let midday_judgments = restored.map(|r| r.midday_judgments.clone()).unwrap_or_default();
    let midday_index = restored.and_then(|r| r.midday_index);
    let message = plan_message(market, "오늘 계획", &plan);
    record_event(dir, Level::Info, "Strategy Engine", &message, None);
    if first < market.open() {
        let slack_message = crate::slack::plan_text(&message, &plan.decision, &judgments);
        plan_notify(&message, &slack_message);
    } else {
        notify(&message);
    }
    {
        let mut v = view.lock().unwrap();
        v.plan = Some(plan.clone());
        v.monthly_loss_notice = monthly_loss_notice;
        (v.afternoon, v.can_resume, v.resume_block, v.midday_eligible) = (None, false, None, false);
    }

    let fractional = fractional_plan(settings, &plan);
    if fractional { times.force_close = settings.us.fractional_close()?; }
    let (mut close_cut, mut no_close_time) = (None, false);
    if let (Some(lead), Ok(true)) = (settings.times.early_close_lead_min, &trading_day) {
        match broker.regular_end(date).await {
            Ok(Some(end)) => {
                let cut = end - chrono::Duration::minutes(lead.into());
                if cut < times.force_close {
                    (times.force_close, close_cut) = (cut, Some(cut));
                    notify(&format!("조기 마감일(정규장 {} 종료): 전량 정리를 {}로 당깁니다", end.format("%H:%M"), cut.format("%H:%M")));
                }
            }
            Ok(None) => {}
            Err(e) => {
                no_close_time = true;
                notify(&format!("정규장 종료 시각을 읽지 못해 오늘은 신규 진입하지 않습니다: {e:#}"));
            }
        }
    }
    let mut session = DaySession::new(plan.clone(), settings.risk.clone(), times.clone(), mode == StartupMode::ExitOnly);
    session.configure_orders(amount_orders(settings, &plan), times.force_close);
    if no_close_time {
        session.block_entries();
    }
    if let Some(p) = &carry {
        session.adopt_holding(&p.code, Holding { entry_price: p.avg_price, qty: p.qty });
        if overnight_carry(dir, date, p, notify) {
            session.mark_overnight();
        }
    }
    // 이월분만 있는 쉬는 날에도 그 종목 분봉을 넣어야 세션이 팔 수 있다.
    let feed_code = plan.instrument.as_ref().map(|i| i.code.clone()).or_else(|| carry.as_ref().map(|p| p.code.clone()));
    let mut day = DayRun {
        broker,
        settings,
        dir,
        shared_dir,
        date,
        view,
        notify,
        plan_notify,
        slack,
        may_write,
        times,
        judgments,
        carryover: carry.is_some(),
        carry_fill_costs: BTreeMap::new(),
        exit_reasons: BTreeMap::new(),
        buy_failures: vec![],
        replan_index: restored.and_then(|r| r.replan_index),
        sell_pnl: BTreeMap::new(),
        prior_record: prior.unwrap_or_else(|| journal::load_day(dir, date)),
        journal_read_error_reported: false,
        session,
        feed_code,
        feed_name: String::new(),
        bars: BTreeMap::new(),
        index: BTreeMap::new(),
        collection: match market {
            Market::Kr => load_collection(&dir.join("bars").join(date.to_string()), settings),
            Market::Us | Market::Btc | Market::BtcUs => BTreeMap::new(),
        },
        backfilled: BTreeMap::new(),
        collection_saved_at: None,
        fed_until: None,
        prev_close: None,
        applied: None,
        pending: None,
        sell_failures: 0,
        fractional_carry_notified: false,
        buy_reject_alerted: Vec::new(),
        positions_unknown: !positions_ok,
        morning: plan,
        startup: mode,
        monthly_checked,
        midday_context,
        midday_plan,
        midday_deadline,
        midday_context_done: midday_outcome.is_some(),
        midday_judgments,
        midday_outcome,
        midday_index,
        manual_resumes: vec![],
        shutting_down: false,
        closed_early: false,
        volume_history: None,
        overnight: recovered,
        overnight_done,
        volume_state: None,
        close_cut,
    };
    let record = day.view_record();
    view.lock().unwrap().day_record = Some(record);
    if matches!(trading_day, Ok(false)) {
        // 휴장일은 일지만 남기고 컨텍스트는 갱신하지 않는다.
        match journal::save_day(dir, &day.record()) {
            Ok(()) => view.lock().unwrap().day_record = None,
            Err(e) => notify(&format!("일지 저장 실패: {e:#}")),
        }
        return Ok(false);
    }
    day.save_journal(false);
    day.applied = day.fills_baseline().await;
    // 야간 보유분은 체결 기준선을 잡은 뒤 개장 동시호가에 판다. 체결되지 않으면 장중 이월분 매도가 맡는다.
    if day.session.is_overnight() && first < market.open() {
        let actions = day.session.sell_carry();
        day.execute(actions, first, None).await;
    }

    if first >= day_close {
        day.tick(first).await; // 마감 뒤 재시작은 남은 틱이 없어 종가를 여기서 읽는다
    }
    for t in ticks {
        while let Some(r) = wait(market, date, t, realtime, requests).await {
            let now = if realtime { market.now().time() } else { t };
            match r {
                Request::Stop => day.user_stop(now).await,
                Request::Shutdown(reply) => {
                    let _ = reply.send(None);
                    day.shutting_down = true;
                    record_event(dir, Level::Info, "Trading Engine", "엔진 끄기 요청", None);
                    day.user_stop(now).await;
                }
                Request::Balance(reply) => reply_balance(broker, view, dir, reply).await,
                Request::Resume(reply) if day.shutting_down => {
                    let _ = reply.send(Err("엔진을 끄는 중입니다".into()));
                }
                Request::Resume(reply) => {
                    let res = day.manual_resume(now).await;
                    if let Err(why) = &res {
                        notify(&format!("거래 재개 거부: {why}"));
                    }
                    let _ = reply.send(res);
                }
            }
        }
        if t >= day_close {
            break;
        }
        if t >= market.open() {
            let before = view.lock().unwrap().broker_errors;
            day.tick(t).await;
            day.overnight_tick(t).await;
            let mut v = view.lock().unwrap();
            if v.last_error_broker && v.broker_errors == before {
                v.last_error = None;
                v.last_error_broker = false;
            }
        }
        if day.shutting_down && day.flat().await {
            day.closed_early = true;
            day.finish(at(date, t)).await;
            return Ok(true);
        }
    }
    if day.overnight.is_some() {
        // 마감 동시호가 랜덤엔드(최대 15:30:30) 뒤에 체결을 한 번 더 본다. 시각 설정이 틀리면 기다리지 않는다.
        if let Some(Ok(confirm)) = settings.overnight.as_ref().map(|o| parse_hm(&o.confirm_time)) {
            while let Some(r) = wait(market, date, confirm, realtime, requests).await {
                if let Some(reply) = idle_request(r, broker, view, dir).await {
                    let _ = reply.send(None);
                    day.shutting_down = true;
                }
            }
        }
        day.overnight_confirm().await;
    }
    day.finish(at(date, day_close)).await;
    // 끄기 요청이 있었으면 정리를 못 마쳤어도 다음 날로 넘어가지 않는다(남은 보유분은 finish가 알렸다).
    Ok(day.shutting_down)
}

/// 장 마감 동시호가 야간 매수 주문과 그 체결 누적
#[derive(Debug, Clone)]
struct OvernightOrder {
    code: String,
    order_id: String,
    qty: u64,
    filled: u64,
    amount: f64,
}

/// 이번 달(`date`의 달) `mode` 일지의 야간 손익 합계
fn overnight_month_pnl(history: &[journal::DayRecord], mode: TradingMode, date: NaiveDate) -> f64 {
    history.iter()
        .filter(|r| r.mode == mode && r.date.year() == date.year() && r.date.month() == date.month())
        .map(|r| r.overnight_pnl_krw)
        .sum()
}

/// 이월분이 직전 거래일 일지의 야간 매수와 종목·수량이 같으면 야간 보유분이다. 다르면 알리고 일반 이월분으로 둔다.
fn overnight_carry<N: Fn(&str)>(dir: &Path, date: NaiveDate, p: &Position, notify: &N) -> bool {
    let Some(o) = journal::last_overnight(dir, date) else { return false };
    let same = o.code == p.code && p.qty == Quantity::from(o.qty);
    if !same {
        notify(&format!("야간 매수 기록({} {}주)과 계좌 이월분({} {}주)이 달라 일반 이월분으로 정리합니다", o.code, o.qty, p.code, p.qty));
    }
    same
}

/// 재시작 복구: `after`(강제 정리) 이후 야간 종목 매수 체결은 야간분뿐이라 그 합계로 기록을 만든다.
fn recover_overnight(fills: &[Fill], code: &str, after: NaiveTime) -> Option<journal::OvernightBuy> {
    let (qty, amount) = fills.iter().filter(|f| f.side == Side::Buy && f.code == code && f.time >= after)
        .fold((0u64, 0.0), |(q, a), f| (q + f.qty.whole().unwrap_or(0), a + f.price * f.qty.shares()));
    (qty > 0).then(|| journal::OvernightBuy { code: code.into(), qty, avg_price: amount / qty as f64 })
}

/// 매핑 종목 중 보유분 하나를 이월로 고른다. 여럿이면 첫 종목만 정리하고 알린다.
fn pick_carry<N: Fn(&str)>(positions: Vec<Position>, settings: &Settings, notify: &N) -> Option<Position> {
    let mapped = [&settings.mapping.up.code, &settings.mapping.down.code, &settings.mapping.sideways.code];
    let carry: Vec<_> = positions.into_iter().filter(|p| p.qty > 0 && mapped.contains(&&p.code)).collect();
    if carry.len() > 1 {
        let codes: Vec<&str> = carry.iter().map(|p| p.code.as_str()).collect();
        notify(&format!("이월 보유 종목 {}: {}만 정리합니다. 나머지는 직접 정리하세요", codes.join(", "), codes[0]));
    }
    carry.into_iter().next()
}

fn mark_stopped<N: Fn(&str)>(dir: &Path, date: NaiveDate, notify: &N) {
    log::warn!("user stop for {date}");
    record_event(dir, Level::Warn, "Trading Engine", "오늘 거래 중지", None);
    let saved = config::load_state(dir).and_then(|mut st| {
        st.stopped_on = Some(date);
        config::save_state(dir, &st)
    });
    if let Err(e) = saved {
        notify(&format!("중지 상태 저장 실패: {e:#}"));
    }
}

/// `target`(벽시계)까지 기다린다. 기다리는 중 요청이 오면 그 요청을 돌려준다.
async fn sleep_until<F: Fn() -> DateTime<FixedOffset>>(
    target: DateTime<FixedOffset>,
    now: F,
    step: std::time::Duration,
    mut requests: Option<&mut mpsc::UnboundedReceiver<Request>>,
) -> Option<Request> {
    // tokio 타이머는 잠자기 중 멈추는 단조 시계라 짧게 나눠 자고 매번 벽시계를 다시 읽는다.
    loop {
        let left = (target - now()).to_std().unwrap_or_default();
        if left.is_zero() {
            return None;
        }
        let nap = tokio::time::sleep(left.min(step));
        match requests.as_mut() {
            Some(rx) => tokio::select! {
                Some(r) = rx.recv() => return Some(r),
                _ = nap => {}
            },
            None => nap.await,
        }
    }
}

/// 실제 시계면 `t`까지 기다린다. 기다리는 중 요청이 오면 그 요청을 돌려준다.
async fn wait(market: Market, date: NaiveDate, t: NaiveTime, realtime: bool, requests: &mut mpsc::UnboundedReceiver<Request>) -> Option<Request> {
    if !realtime {
        return requests.try_recv().ok();
    }
    sleep_until(market.at(date, t), || market.now(), WALL_STEP, Some(requests)).await
}

/// 결정과 월 손실 검사를 마쳤는지를 돌려준다.
async fn plan_decision<B: Broker, N: Fn(&str) + Sync>(
    broker: &B,
    s: &Settings,
    dir: &Path,
    date: NaiveDate,
    judgments: &[Judgment],
    notify: &N,
    monthly_loss_notice: &mut Option<String>,
) -> (Decision, bool) {
    let rest = |reason| (Decision::Rest { reason }, false);
    let mut state = match config::load_state(dir) {
        Ok(st) => st,
        Err(e) => {
            notify(&format!("상태 파일을 읽지 못해 오늘은 쉽니다: {e:#}"));
            return rest(RestReason::DataError);
        }
    };
    if state.stopped_on == Some(date) {
        return rest(RestReason::StoppedByUser);
    }
    let kis_live = s.market == Market::Kr && s.mode == TradingMode::Live && !broker.mixed_account();
    if state.halted && !kis_live {
        return rest(RestReason::Halted);
    }
    let month = format!("{:04}-{:02}", date.year(), date.month());
    if kis_live {
        // 입출금을 손익에서 제외하고 화면 월 수익률도 오늘 계획의 투입금을 기준으로 표시한다.
        let budget = s.daily_budget_krw as f64;
        let baseline = (budget > 0.0).then(|| MonthlyBaseline { month: month.clone(), value_krw: budget, mode: s.mode });
        if state.halted || state.monthly_baseline != baseline {
            state.halted = false;
            state.monthly_baseline = baseline;
            if let Err(e) = config::save_state(dir, &state) {
                notify(&format!("월 손실 기준 투입금 저장 실패: {e:#}"));
                if budget > 0.0 {
                    return rest(RestReason::DataError);
                }
            }
        }
    }
    // 계좌에 직접 보유분이 섞인 미장·비트코인은 기준 금액 + 이번 달 일지 손익을 평가액으로 본다. 모의는 가상 계좌 평가액을 본다.
    let base = match s.market {
        _ if s.mode == TradingMode::Paper => None,
        Market::Us => Some(("미장", s.us.monthly_base_usd)),
        Market::Btc => Some(("비트코인", s.btc.monthly_base)),
        Market::BtcUs => Some(("비트코인 ETF", s.btc_us.monthly_base)),
        Market::Kr => None,
    };
    let value = match (s.market, base) {
        (_, Some((label, base))) => journal::load_all(dir).and_then(|h| {
            let days: Vec<_> = h.iter().map(|r| (r.date, crate::dashboard::day_pnl_krw(r))).collect();
            us_month_value(label, base, &days, &month)
        }).map(Some),
        // 국장 실전은 KIS만 아래에서 일지 손익으로 검사한다.
        (Market::Kr, _) if s.mode == TradingMode::Live => Ok(None),
        (_, None) => broker.account_value_krw().await.map(Some),
    };
    let value = match value {
        Ok(v) => v,
        Err(e) => {
            notify(&format!("월 손실 기준 평가액을 정하지 못해 오늘은 쉽니다: {e:#}"));
            return rest(RestReason::DataError);
        }
    };
    match (value, &state.monthly_baseline) {
        (None, _) => {}
        (Some(value), Some(b)) if b.month == month && b.mode == s.mode => {
            if monthly_halt(b.value_krw, value, &s.risk) {
                state.halted = true;
                if let Err(e) = config::save_state(dir, &state) {
                    notify(&format!("정지 상태 저장 실패: {e:#}"));
                }
                notify("월 누적 손실 한도에 닿아 자동매매를 정지했습니다. 설정에서 다시 켜야 재개합니다");
                return rest(RestReason::Halted);
            }
        }
        (Some(value), _) => {
            state.monthly_baseline = Some(MonthlyBaseline { month, value_krw: value, mode: s.mode });
            if let Err(e) = config::save_state(dir, &state) {
                notify(&format!("월초 기준 저장 실패로 오늘은 쉽니다: {e:#}"));
                return rest(RestReason::DataError);
            }
        }
    }
    let checked = |reason| (Decision::Rest { reason }, true);
    if s.daily_budget_krw == 0 {
        return checked(RestReason::NoBudget);
    }
    let history = match journal::load_all(dir) {
        Ok(h) => h,
        Err(e) => {
            notify(&format!("일지를 읽지 못해 오늘은 쉽니다: {e:#}"));
            return checked(RestReason::DataError);
        }
    };
    if kis_live {
        let pnl: f64 = history.iter()
            .filter(|r| r.mode == s.mode && r.date.year() == date.year() && r.date.month() == date.month())
            .map(crate::dashboard::day_pnl_krw)
            .sum();
        let budget = s.daily_budget_krw as f64;
        let pct = s.risk.monthly_loss_pct;
        let limit = budget * pct / 100.0;
        if pnl <= -limit {
            let won = |amount| crate::slack::money(Market::Kr, amount, false);
            let message = format!(
                "이번 달 누적 손실 {}이 월 손실 한도 {}(하루 투입금 {} × {pct}%)에 도달해 오늘은 쉽니다. 계속 거래하려면 설정 > 투입금과 위험 한도 > 실전에서 월 손실 한도(%)를 올리세요.",
                won(-pnl), won(limit), won(budget)
            );
            notify(&message);
            *monthly_loss_notice = Some(message);
            return rest(RestReason::Halted);
        }
    }
    let scores = rolling_scores(&journal::to_scored(&history), s.vote.window_days);
    let decision = decide(judgments, &scores, &s.vote, s.rest_on_weak_evidence());
    // 미장만: 투입금으로 1주도 못 사는 날은 쉼이다(국장은 계획을 두고 진입만 하지 않는다). 현재가를 모르면 계획대로 둔다.
    // 비트코인 ETF는 1주가 투입금보다 비싸면 쉬지 않고 소수점으로 산다(`with_fraction`).
    if s.market == Market::Us && !fractional_plan(s, &plan_for(s, date, decision.clone())) {
        if let Some(code) = plan_for(s, date, decision.clone()).instrument.map(|i| i.code) {
            match broker.last_price(&code).await {
                Ok(price) if (s.plan_budget() as f64 / price).floor() < 1.0 => return checked(RestReason::BudgetBelowOneShare),
                Ok(_) => {}
                Err(e) => log::warn!("{code} 현재가를 몰라 1주 가능 여부를 건너뜀: {e:#}"),
            }
        }
    }
    (decision, true)
}

/// 미장·비트코인 월 손실 판단용 평가액: 직접 넣은 기준 금액 + 이번 달 일지 손익. 계좌에 자동매매와 무관한 보유분이 있어 계좌 평가액을 쓰지 않는다.
pub(crate) fn us_month_value(label: &str, base_usd: f64, days: &[(NaiveDate, f64)], month: &str) -> anyhow::Result<f64> {
    if base_usd.is_nan() || base_usd <= 0.0 {
        anyhow::bail!("{label} 월 손실 기준 금액이 설정되지 않았습니다. 설정에서 입력하세요");
    }
    Ok(base_usd + days.iter().filter(|(d, _)| d.format("%Y-%m").to_string() == month).map(|(_, pnl)| pnl).sum::<f64>())
}

/// 손익을 반영한 오늘 투입금을 채운 설정. 일지·상태를 못 읽거나 쓰면 설정 투입금 그대로 계획한다.
fn with_plan_budget(s: &Settings, dir: &Path, date: NaiveDate, notify: &impl Fn(&str)) -> Settings {
    let budget = (|| {
        let mut state = config::load_state(dir)?;
        let days: Vec<_> = journal::load_all(dir)?.iter().filter(|r| r.mode == s.mode).map(|r| (r.date, crate::dashboard::day_pnl_krw(r))).collect();
        let (budget, base) = compounded_budget(s.daily_budget_krw, state.budget_base.as_ref(), &days, date);
        if state.budget_base.as_ref() != Some(&base) {
            state.budget_base = Some(base);
            config::save_state(dir, &state)?;
        }
        anyhow::Ok(budget)
    })();
    let plan_budget_krw = match budget {
        Ok(b) => Some(b),
        Err(e) => {
            notify(&format!("손익 반영 투입금을 정하지 못해 설정 투입금으로 계획합니다: {e:#}"));
            None
        }
    };
    Settings { plan_budget_krw, ..s.clone() }
}

/// 오늘 투입금: 설정 투입금 + 기준일부터 어제까지 일지 손익. 설정 투입금이 바뀌면 오늘을 새 기준일로 잡는다.
pub(crate) fn compounded_budget(budget: u64, base: Option<&config::BudgetBase>, days: &[(NaiveDate, f64)], date: NaiveDate) -> (u64, config::BudgetBase) {
    let base = base.filter(|b| b.budget == budget).cloned().unwrap_or(config::BudgetBase { budget, since: date });
    let pnl: f64 = days.iter().filter(|(d, _)| *d >= base.since && *d < date).map(|(_, p)| p).sum();
    ((budget as f64 + pnl).max(0.0).floor() as u64, base)
}

/// 계좌 쪽 사유라 곧바로 다시 내도 거절될 매수 거절 코드(KIS·토스)와 그 설명.
// shortcut: 확인된 코드만 담았다, 다른 계좌 거절 코드를 만나면 여기에 추가한다.
const EXTERNAL_REJECTS: [(&str, &str); 7] = [
    ("APBK0952", "잔액 부족(주문가능금액 초과)"),
    ("APBK1497", "계좌 권한 없음(파생ETF 미신청)"),
    ("APBK1681", "기본예탁금 미충족(레버리지·인버스 ETF 매수 불가)"),
    ("insufficient-buying-power", "잔액 부족(주문가능금액 초과)"),
    ("prerequisite-required", "사전 자격 요건 미충족(교육·약관·위험 고지)"),
    ("account-restricted", "계좌 매매 제한"),
    ("investor-exchange-not-integrated", "토스 투자자지시 거래소 설정이 통합(SOR)이 아님"),
];

pub(crate) fn external_reject(why: &str) -> Option<&'static str> {
    EXTERNAL_REJECTS.iter().find(|(code, _)| why.contains(code)).map(|(_, cause)| *cause)
}

pub(crate) fn plan_for(settings: &Settings, date: NaiveDate, decision: Decision) -> DayPlan {
    let decision = match decision {
        Decision::Trade { regime: Regime::Sideways, share, voters } if settings.rest_on_sideways() => {
            Decision::Rest { reason: RestReason::SidewaysVote { share, voters, instrument: settings.mapping.sideways.clone() } }
        }
        Decision::Trade { regime, .. } if settings.rest_regimes.contains(&regime) => Decision::Rest { reason: RestReason::RegimeRest { regime } },
        other => other,
    };
    let instrument = match &decision {
        Decision::Trade { regime: Regime::Up, .. } => Some(settings.mapping.up.clone()),
        Decision::Trade { regime: Regime::Down, .. } => Some(settings.mapping.down.clone()),
        Decision::Trade { regime: Regime::Sideways, .. } => Some(settings.mapping.sideways.clone()),
        Decision::Rest { .. } => None,
    };
    DayPlan { date, decision, instrument, budget_krw: settings.plan_budget(), fractional: false }
}

/// 화면 예: "하락 (득표 80%) → 252670"
fn plan_label(plan: &DayPlan) -> String {
    match (&plan.decision, &plan.instrument) {
        (Decision::Trade { regime, share, .. }, Some(i)) => format!("{} (득표 {:.0}%) → {}", regime_ko(*regime), share * 100.0, i.code),
        (Decision::Trade { regime, .. }, None) => regime_ko(*regime).into(),
        (Decision::Rest { reason }, _) => format!("쉼({})", rest_ko(reason)),
    }
}

/// 오늘 계획 카드의 "오후:" 줄
fn afternoon_label(o: &MiddayOutcome, plan: &DayPlan) -> String {
    match o {
        MiddayOutcome::Applied { .. } => plan_label(plan),
        MiddayOutcome::KeptMorning { reason, .. } => format!("오전 계획 유지({reason})"),
        MiddayOutcome::Refused { reason } => format!("재계획 거부({reason})"),
        MiddayOutcome::Skipped { reason } => format!("정오 재판단 안 함({reason})"),
    }
}

fn vote_text(regime: Regime, share: f64, voters: &[String]) -> String {
    format!("{regime:?} (득표 {:.0}%, {})", share * 100.0, voters.join("·"))
}

fn plan_message(market: Market, title: &str, p: &DayPlan) -> String {
    match (&p.decision, &p.instrument) {
        (Decision::Trade { regime, share, voters }, Some(i)) => format!(
            "{title}: {} → {} {:?}, 투입금 {}",
            vote_text(*regime, *share, voters),
            i.code,
            i.strategy,
            crate::slack::money(market, p.budget_krw as f64, false)
        ),
        (Decision::Rest { reason }, _) => format!("오늘은 쉽니다: {}", rest_ko(reason)),
        (d, None) => format!("{title}: {d:?}"),
    }
}

/// 정오 재판단 알림. 계획이 바뀌면 오전 계획과 같은 형식, 아니면 결과 뒤에 정오 투표를 붙인다.
fn midday_message(market: Market, outcome: &MiddayOutcome, label: &str, plan: &DayPlan, vote: Option<&Decision>) -> String {
    match (outcome, vote) {
        (MiddayOutcome::Applied { decision: Decision::Trade { .. }, .. }, _) => plan_message(market, "오후 계획", plan),
        (_, Some(Decision::Trade { regime, share, voters })) => format!("오후 계획: {label} · 정오 투표 {}", vote_text(*regime, *share, voters)),
        _ => format!("오후 계획: {label}"),
    }
}

struct Pending {
    action: Action,
    /// 결과를 모르는 주문은 번호도 모른다.
    order_id: Option<String>,
    filled: Quantity,
    ticks: u32,
    /// 주문 직전 그 종목 분봉 종가(체결가 차이 기록용, 비트코인 엔진만)
    ref_price: Option<f64>,
}

struct DayRun<'a, B, N> {
    broker: &'a B,
    settings: &'a Settings,
    /// 엔진 폴더(상태·일지·분봉)
    dir: &'a Path,
    /// 판단·컨텍스트 폴더
    shared_dir: &'a Path,
    date: NaiveDate,
    view: &'a Mutex<RuntimeView>,
    notify: &'a N,
    /// 계획 알림(앱 본문, Slack 본문)
    plan_notify: &'a (dyn Fn(&str, &str) + Sync),
    /// 실전 엔진이면 Slack으로만 보내는 알림(체결·매도 완료).
    slack: &'a (dyn Fn(&str) + Sync),
    /// 지금 이 엔진이 그 컨텍스트 파일의 작성자인지
    may_write: &'a (dyn Fn(ContextWrite) -> bool + Sync),
    times: DayTimes,
    judgments: Vec<Judgment>,
    carryover: bool,
    carry_fill_costs: BTreeMap<usize, f64>,
    exit_reasons: BTreeMap<usize, Option<ExitReason>>,
    buy_failures: Vec<journal::BuyFailure>,
    replan_index: Option<f64>,
    /// 종목별 이번 보유분 매도 실현 손익 누적. 매도 완료 알림 뒤 지운다.
    sell_pnl: BTreeMap<String, f64>,
    /// 시작할 때 읽은 오늘 일지. 못 읽었으면 장중에도 덮어쓰지 않는다.
    prior_record: anyhow::Result<Option<journal::DayRecord>>,
    journal_read_error_reported: bool,
    session: DaySession,
    feed_code: Option<String>,
    /// 분봉 응답이 알려준 feed_code의 종목명
    feed_name: String,
    bars: BTreeMap<NaiveTime, Bar>,
    index: BTreeMap<NaiveTime, Bar>,
    /// 국장 비교용 분봉(파일 이름 → 분봉). 매매용 `bars`·`index`와 따로 두고, 시작 때 오늘 저장분을 읽어 둔다.
    collection: BTreeMap<String, BTreeMap<NaiveTime, Bar>>,
    /// 종목별로 거슬러 조회를 마친 분. 채울 수 없는 구간을 다시 묻지 않는다.
    backfilled: BTreeMap<String, BTreeSet<NaiveTime>>,
    collection_saved_at: Option<NaiveTime>,
    fed_until: Option<NaiveTime>,
    /// 재계획으로 분봉 종목을 바꾸기 전 마지막 종가. 새 종목 분봉이 끝내 안 와도 강제 정리 봉을 만든다.
    prev_close: Option<f64>,
    /// (방향, 종목) → 세션에 넣은 (누적 수량, 누적 금액). None이면 기준을 아직 못 잡았다.
    applied: Option<BTreeMap<(Side, String), (Quantity, f64)>>,
    pending: Option<Pending>,
    sell_failures: u32,
    fractional_carry_notified: bool,
    /// 외부 요인 매수 거절 알림(실전은 Slack 포함)을 보낸 사유. 사유별로 하루 한 번만 보낸다.
    buy_reject_alerted: Vec<&'static str>,
    /// 시작 때 잔고 조회가 실패했으면 성공할 때까지 틱마다 다시 읽는다.
    positions_unknown: bool,
    /// 오전 계획. 재계획해도 일지의 `plan`은 이것이다.
    morning: DayPlan,
    startup: StartupMode,
    /// 오전에 월 손실 검사를 마쳤는지. 안 했으면 수동 재개를 거부한다.
    monthly_checked: bool,
    midday_context: NaiveTime,
    midday_plan: NaiveTime,
    midday_deadline: DateTime<FixedOffset>,
    midday_context_done: bool,
    midday_judgments: Vec<Judgment>,
    /// Some이면 12:50 단계를 마쳤다.
    midday_outcome: Option<journal::MiddayOutcome>,
    midday_index: Option<f64>,
    manual_resumes: Vec<NaiveTime>,
    /// 엔진 끄기 요청을 받아 정리 중
    shutting_down: bool,
    /// 장 마감 전에 끝냈다. 실제 장 유형을 모르므로 지수 종가를 남기지 않는다.
    closed_early: bool,
    /// 거래량 진입 조건에 쓰는 지난 기록일 분봉(분봉 이름, 날짜별 분봉)
    volume_history: Option<(String, Vec<BTreeMap<NaiveTime, Bar>>)>,
    /// 장 마감 동시호가 야간 매수 주문. 데이트레이딩 `pending`과 따로 들어 3틱 취소를 받지 않는다.
    overnight: Option<OvernightOrder>,
    /// 오늘 야간 매수 판정을 끝냈다(샀든 안 샀든).
    overnight_done: bool,
    /// 마지막으로 기록한 거래량 조건 결과(바뀔 때만 이벤트를 남긴다)
    volume_state: Option<Option<bool>>,
    /// 조기 마감일에 당긴 전량 정리 시각. 재계획해도 유지한다.
    close_cut: Option<NaiveTime>,
}

/// 분봉 폴더의 지수 파일 이름. 미장은 지수 대용 종목이 매핑 종목과 같을 수 있어 종목코드를 쓰지 않는다.
pub(crate) fn index_bars_name(market: Market) -> &'static str {
    match market {
        Market::Kr => "kospi200",
        Market::Us | Market::Btc | Market::BtcUs => "index",
    }
}

/// 같은 날 앞 실행이 저장한 봉과 합친다(같은 시각은 새 값).
fn save_bars(day_dir: &Path, name: &str, bars: &BTreeMap<NaiveTime, Bar>) -> anyhow::Result<()> {
    if bars.is_empty() {
        return Ok(());
    }
    let path = day_dir.join(format!("{name}.json"));
    let mut merged: BTreeMap<NaiveTime, Bar> = match storage::read_json::<Vec<Bar>>(&path) {
        Ok(v) => v.unwrap_or_default().into_iter().map(|b| (b.time, b)).collect(),
        Err(e) => {
            log::warn!("bars {name} unreadable, overwriting: {e:#}");
            BTreeMap::new()
        }
    };
    merged.extend(bars.iter().map(|(t, b)| (*t, b.clone())));
    let v: Vec<&Bar> = merged.values().collect();
    storage::write_json_atomic(&path, &v)
}

/// 전략 비교용으로 모으는 상승·하락·횡보 종목. 국장은 가상 4조합의 상승 종목도 모은다.
fn comparison_codes(settings: &Settings) -> BTreeSet<String> {
    let m = &settings.mapping;
    let fixed = if settings.market == Market::Kr { &crate::comparison::UP_CODES[..] } else { &[] };
    [&m.up, &m.down, &m.sideways].into_iter().map(|i| i.code.clone()).chain(fixed.iter().map(|c| c.to_string())).collect()
}

/// 오늘 앞 실행이 저장해 둔 비교용 분봉(지수와 비교 종목)
fn load_collection(day_dir: &Path, settings: &Settings) -> BTreeMap<String, BTreeMap<NaiveTime, Bar>> {
    std::iter::once(index_bars_name(settings.market).to_string())
        .chain(comparison_codes(settings))
        .map(|name| {
            let bars: Vec<Bar> = storage::read_json(&day_dir.join(format!("{name}.json"))).ok().flatten().unwrap_or_default();
            (name, bars.into_iter().map(|b| (b.time, b)).collect())
        })
        .collect()
}

/// `from..=to` 매분 중 봉이 없는 구간들(양끝 포함)
fn missing_ranges(have: &BTreeSet<NaiveTime>, from: NaiveTime, to: NaiveTime) -> Vec<(NaiveTime, NaiveTime)> {
    let minute = chrono::Duration::minutes(1);
    let mut out: Vec<(NaiveTime, NaiveTime)> = Vec::new();
    let mut m = from;
    while m <= to {
        if !have.contains(&m) {
            match out.last_mut() {
                Some((_, end)) if *end + minute == m => *end = m,
                _ => out.push((m, m)),
            }
        }
        m += minute;
    }
    out
}

/// 직전 `window_min`분(지금 분 제외) 거래량 합이 지난 기록일 같은 구간 합의 중앙값 × `min_ratio` 이상인지. 그 구간 기록이 있는 날이 없으면 None.
pub(crate) fn volume_ok(recent: &BTreeMap<NaiveTime, Bar>, past: &[BTreeMap<NaiveTime, Bar>], now: NaiveTime, gate: &config::VolumeGate) -> Option<bool> {
    let (from, wrapped) = now.overflowing_sub_signed(chrono::Duration::minutes(gate.window_min.into()));
    let from = if wrapped != 0 { NaiveTime::MIN } else { from };
    let sum = |bars: &BTreeMap<NaiveTime, Bar>| bars.range(from..now).map(|(_, b)| b.volume).sum::<u64>();
    let mut sums: Vec<u64> = past.iter().filter(|d| d.range(from..now).next().is_some()).map(sum).collect();
    if sums.is_empty() {
        return None;
    }
    sums.sort_unstable();
    let n = sums.len();
    let median = if n % 2 == 1 { sums[n / 2] as f64 } else { (sums[n / 2 - 1] + sums[n / 2]) as f64 / 2.0 };
    Some(sum(recent) as f64 >= median * gate.min_ratio)
}

/// `date` 전 기록일의 `name` 분봉을 최근 날부터 최대 `days`일 읽는다(봉이 없는 날은 건너뛴다).
pub(crate) fn volume_history(dir: &Path, date: NaiveDate, name: &str, days: usize) -> Vec<BTreeMap<NaiveTime, Bar>> {
    let root = dir.join("bars");
    let mut dates: Vec<NaiveDate> = std::fs::read_dir(&root).into_iter().flatten().flatten()
        .filter_map(|e| e.file_name().to_str()?.parse().ok())
        .filter(|d| *d < date)
        .collect();
    dates.sort_unstable_by(|a, b| b.cmp(a));
    dates.into_iter()
        .filter_map(|d| storage::read_json::<Vec<Bar>>(&root.join(d.to_string()).join(format!("{name}.json"))).ok().flatten())
        .filter(|bars| !bars.is_empty())
        .take(days)
        .map(|bars| bars.into_iter().map(|b| (b.time, b)).collect())
        .collect()
}

/// 금액 매수·소수점 매도로 주문하는지(업비트는 항상, 미장은 소수점 횡보 계획)
fn amount_orders(s: &Settings, plan: &DayPlan) -> bool {
    s.market == Market::Btc || fractional_plan(s, plan)
}

/// 비트코인 ETF 계획 종목 1주가 투입금보다 비싸면 금액(소수점) 주문 계획으로 바꾼다. 현재가를 모르면 정수 주 계획으로 둔다.
async fn with_fraction<B: Broker>(broker: &B, s: &Settings, mut plan: DayPlan) -> DayPlan {
    let Some(code) = plan.instrument.as_ref().map(|i| i.code.clone()).filter(|_| s.market == Market::BtcUs) else { return plan };
    match broker.last_price(&code).await {
        Ok(price) => plan.fractional = (plan.budget_krw as f64 / price).floor() < 1.0,
        Err(e) => log::warn!("{code} 현재가를 몰라 정수 주로 계획함: {e:#}"),
    }
    plan
}

fn fractional_plan(s: &Settings, plan: &DayPlan) -> bool {
    plan.fractional || s.market == Market::Us
        && matches!(plan.decision, Decision::Trade { regime: crate::judgment::Regime::Sideways, .. })
        && plan.instrument.as_ref().is_some_and(|i| i.code == s.mapping.sideways.code)
}

fn totals(fills: &[Fill]) -> BTreeMap<(Side, String), (Quantity, f64, NaiveTime)> {
    let mut m: BTreeMap<(Side, String), (Quantity, f64, NaiveTime)> = BTreeMap::new();
    for f in fills {
        let e = m.entry((f.side, f.code.clone())).or_insert((0.into(), 0.0, f.time));
        e.0 += f.qty;
        e.1 += f.price * f.qty.shares();
        e.2 = e.2.max(f.time);
    }
    m
}

impl<B: Broker, N: Fn(&str) + Sync> DayRun<'_, B, N> {
    fn error(&self, service: &str, msg: String) {
        log::error!("{msg}");
        record_event(self.dir, Level::Error, service, &msg, None);
        let mut view = self.view.lock().unwrap();
        view.last_error = Some(msg);
        view.last_error_broker = matches!(service, "Broker API" | "Market Data");
        if view.last_error_broker {
            view.broker_ok = Some(false);
            view.broker_errors += 1;
        }
    }

    /// 시작 전에 이미 있던 오늘 체결은 세션에 넣지 않는다(재시작 대비).
    async fn fills_baseline(&mut self) -> Option<BTreeMap<(Side, String), (Quantity, f64)>> {
        match self.broker.today_fills().await {
            Ok(f) => Some(totals(&f).into_iter().map(|(k, (q, a, _))| (k, (q, a))).collect()),
            Err(e) => {
                self.error("Broker API", format!("체결 기준 조회 실패: {e:#}"));
                None
            }
        }
    }

    /// 체결 누적을 대조해 늘어난 만큼만 세션에 넣는다. 주문별·체결별 응답 모두 같은 결과다.
    async fn reconcile(&mut self) {
        let fills = match self.broker.today_fills().await {
            Ok(f) => f,
            Err(e) => return self.error("Broker API", format!("체결 조회 실패: {e:#}")),
        };
        let Some(applied) = self.applied.as_mut() else { return };
        let mut applied_any = false;
        for ((side, code), (q, amt, time)) in totals(&fills) {
            let done = applied.entry((side, code.clone())).or_insert((0.into(), 0.0));
            if q <= done.0 {
                continue;
            }
            let dq = q - done.0;
            let fill = Fill { side, code, qty: dq, price: (amt - done.1) / dq.shares(), time };
            *done = (q, amt);
            // 15:15 이후 이 종목 매수는 야간분뿐이다. 세션에 넘기면 "계획에 없는 체결"이 된다.
            if let Some(o) = self.overnight.as_mut().filter(|o| fill.side == Side::Buy && o.code == fill.code) {
                o.filled += fill.qty.whole().unwrap_or(0);
                o.amount += fill.price * fill.qty.shares();
                record_event(self.dir, Level::Info, "Overnight", "야간 매수 체결", Some(format!("{fill:?}")));
                continue;
            }
            if let Some(p) = self.pending.as_mut() {
                let (s, c) = match &p.action {
                    Action::Buy { code, .. } | Action::BuyAmount { code, .. } => (Side::Buy, code),
                    Action::Sell { code, .. } => (Side::Sell, code),
                };
                if s == fill.side && *c == fill.code {
                    p.filled += dq;
                    if let Some(r) = p.ref_price.filter(|r| *r > 0.0) {
                        let pct = (fill.price / r - 1.0) * 100.0;
                        record_event(self.dir, Level::Info, "Order Worker", &format!("체결가 차이 {pct:+.2}%"), Some(format!("{:?} {} 주문 직전 {r} → 체결 {}", fill.side, fill.code, fill.price)));
                    }
                }
            }
            log::info!("fill {fill:?}");
            let carry_cost = self.session.carry().filter(|(code, h)|
                fill.side == Side::Sell && *code == fill.code && fill.qty <= h.qty
            ).map(|(_, h)| h.entry_price);
            // 거래 화면 손익과 같은 매입가: 이월분은 이월 평단, 당일분은 보유 평단(매도량 이상 보유 시).
            let sold_entry = carry_cost.or_else(|| self.session.holding()
                .filter(|(code, h)| fill.side == Side::Sell && *code == fill.code && fill.qty <= h.qty)
                .map(|(_, h)| h.entry_price));
            let index = self.session.fills().len();
            record_event(self.dir, Level::Info, "Order Worker", "주문 체결", Some(format!("{fill:?}")));
            if self.session.on_fill(&fill) {
                if fill.side == Side::Sell {
                    if let Some(Action::Sell { code, reason, .. }) = self.pending.as_ref().map(|p| &p.action) {
                        if *code == fill.code {
                            self.exit_reasons.insert(index, *reason);
                        }
                    }
                }
                if let Some(cost) = carry_cost {
                    self.carry_fill_costs.insert(index, cost);
                }
                applied_any = true;
                // 체결마다 알리고, 매도로 그 종목 보유가 0이 되면 누적 실현 손익으로 매도 완료를 알린다.
                let m = &self.settings.mapping;
                let name = [&m.up, &m.down, &m.sideways].into_iter().find(|i| i.code == fill.code).map(|i| i.name.as_str())
                    .or_else(|| (self.feed_code.as_deref() == Some(fill.code.as_str())).then_some(self.feed_name.as_str()))
                    .unwrap_or("");
                let label = crate::slack::label(name, &fill.code);
                let market = self.settings.market;
                (self.slack)(&crate::slack::fill_text(market, fill.side, &label, fill.qty, fill.price));
                if fill.side == Side::Sell {
                    if let Some(entry) = sold_entry {
                        let (amount, cost) = (fill.qty.shares() * fill.price, fill.qty.shares() * entry);
                        *self.sell_pnl.entry(fill.code.clone()).or_default() += amount - cost - self.settings.fee_rate * (amount + cost);
                    }
                    let still_held = [self.session.holding(), self.session.carry()].into_iter().flatten().any(|(code, _)| code == fill.code);
                    if !still_held {
                        // shortcut: 매입가를 모르는 매도분(재시작 전 체결 등)만 있으면 완료 알림을 건너뛴다, 필요해지면 "손익 미상"으로 보낸다.
                        if let Some(pnl) = self.sell_pnl.remove(&fill.code) {
                            (self.slack)(&crate::slack::sell_done_text(market, &label, pnl));
                        }
                    }
                }
            } else {
                (self.notify)(&format!("계획에 없는 체결을 반영하지 않았습니다. 직접 확인하세요: {:?} {} {}주", fill.side, fill.code, fill.qty));
            }
        }
        // 앱이 죽어도 재시작한 실행이 이 체결을 잃지 않게 바로 남긴다.
        if applied_any {
            self.save_journal(false);
        }
    }

    /// 전량 체결이면 풀고, pending_ticks 틱이 지나도 남으면 취소 후 실패 처리한다.
    async fn check_pending(&mut self) {
        let Some(p) = self.pending.as_mut() else { return };
        let complete = match &p.action {
            Action::Buy { qty, .. } => p.filled >= *qty,
            Action::Sell { qty, .. } => p.filled >= *qty,
            Action::BuyAmount { .. } => match &p.order_id {
                Some(id) => self.broker.terminal_fill(id).await == Some(p.filled),
                None => false,
            },
        };
        if complete {
            if matches!(p.action, Action::BuyAmount { .. }) { self.session.finish_pending(&p.action); }
            if matches!(p.action, Action::Sell { .. }) {
                self.sell_failures = 0;
            }
            self.pending = None;
            return;
        }
        p.ticks += 1;
        let limit = self.settings.pending_ticks;
        if p.ticks >= limit {
            let p = self.pending.take().expect("checked");
            self.cancel_and_fail(p, &format!("{limit}틱 안에 전량 체결되지 않음")).await;
        }
    }

    /// 취소하지 못한 매수는 늦게 체결될 수 있으므로 그날 신규 진입을 끊는다.
    /// 토스는 미종결 매도의 잔량을 장부에 예약해 재시도 시 봇의 매도 가능 수량을 초과하는 주문을 거부한다.
    async fn cancel_and_fail(&mut self, p: Pending, why: &str) {
        let cancelled = match &p.order_id {
            Some(id) => self.broker.cancel_order(id).await.map_err(|e| log::warn!("cancel {id} failed: {e:#}")).is_ok(),
            None => false,
        };
        if cancelled && matches!(p.action, Action::BuyAmount { .. }) {
            self.session.block_entries();
            (self.notify)("금액 매수의 최종 체결을 확인하지 못해 오늘은 추가 진입을 중단합니다");
        }
        if !cancelled && matches!(p.action, Action::Buy { .. } | Action::BuyAmount { .. }) {
            self.session.block_entries();
            if p.order_id.is_some() {
                (self.notify)("매수 주문 취소에 실패해 오늘은 더 진입하지 않습니다");
            } // 번호 없는(결과 불명) 매수는 order_unknown에서 이미 알렸다
        }
        self.session.finish_pending(&p.action);
        self.report_failure(&p.action, why);
    }

    /// 전송 오류·타임아웃 등으로 접수 여부를 모른다. 대기로 두고 체결 조회로 맞춘다.
    fn order_unknown(&mut self, a: Action, why: &str) {
        self.record_buy_failure(&a, why, true);
        self.error("Order Worker", format!("주문 결과 불명 {a:?}: {why}"));
        if matches!(a, Action::Buy { .. } | Action::BuyAmount { .. }) {
            self.session.block_entries();
            (self.notify)(&format!("매수 결과를 알 수 없어 오늘은 더 진입하지 않습니다: {why}"));
        }
        self.pending = Some(Pending { action: a, order_id: None, filled: 0.into(), ticks: 0, ref_price: None });
    }

    fn order_failed(&mut self, a: &Action, why: &str) {
        self.session.on_order_failed(a);
        self.record_buy_failure(a, why, false);
        self.report_failure(a, why);
    }

    fn record_buy_failure(&mut self, a: &Action, why: &str, uncertain: bool) {
        if matches!(a, Action::Buy { .. } | Action::BuyAmount { .. }) {
            self.buy_failures.push(journal::BuyFailure {
                signal_time: self.session.last_buy_at(), action: a.clone(), reason: why.into(), uncertain,
            });
            self.save_journal(false);
        }
    }

    fn report_failure(&mut self, a: &Action, why: &str) {
        self.error("Order Worker", format!("주문 실패 {a:?}: {why}"));
        match a {
            Action::BuyAmount { code, .. } => { self.session.pause_buys(); (self.notify)(&format!("금액 매수 실패 {code}: {why}")); }
            Action::Buy { code, qty } => match external_reject(why) {
                Some(cause) => {
                    self.session.pause_buys();
                    if !self.buy_reject_alerted.contains(&cause) {
                        self.buy_reject_alerted.push(cause);
                        let minutes = self.settings.risk.buy_retry_cooldown_min;
                        (self.notify)(&format!("매수 실패 {code} {qty}주: {cause}. {minutes}분 동안 새 매수를 멈추고, 전략이 다시 신호를 내면 매수합니다\n{why}"));
                    }
                }
                None => (self.notify)(&format!("매수 실패 {code} {qty}주: {why}")),
            },
            Action::Sell { code, qty, .. } => {
                self.sell_failures += 1;
                record_event(self.dir, Level::Warn, "Order Worker", "매도 재시도 예정", Some(format!("{code} {qty}주, 연속 실패 {}회", self.sell_failures)));
                if self.sell_failures.is_multiple_of(self.settings.sell_fail_alert) {
                    (self.notify)(&format!("매도 {}회 연속 실패 {code} {qty}주, 계속 재시도합니다: {why}", self.sell_failures));
                }
            }
        }
    }

    /// 이번 틱에 받은 그 종목 분봉 종가
    fn cached_close(&self, code: &str) -> Option<f64> {
        self.bars.values().next_back().filter(|_| self.feed_code.as_deref() == Some(code)).map(|b| b.close)
    }

    async fn buy_limit_price(&mut self) -> Option<anyhow::Result<u64>> {
        let code = &self.session.plan().instrument.as_ref()?.code;
        let offset = self.settings.buy_limit_offset(code)?;
        let last = match self.cached_close(code) {
            Some(close) => Ok(close),
            None => self.broker.last_price(code).await,
        };
        Some(last.and_then(|p| config::kr_limit_price(p, offset)))
    }

    async fn execute(&mut self, actions: Vec<Action>, now: NaiveTime, buy_limit: Option<&anyhow::Result<u64>>) {
        for mut a in actions {
            if let Action::Buy { code, qty } = &a {
                if self.settings.market == Market::Kr && !matches!(buy_limit, Some(Err(_))) {
                    let price = buy_limit.and_then(|p| p.as_ref().ok()).copied();
                    match self.broker.kr_cash_qty(code, price, self.settings.fee_rate).await {
                        Ok(Some(0)) => {
                            self.order_failed(&a, "insufficient-buying-power: 미수 없는 매수가능수량 0주");
                            continue;
                        }
                        Ok(Some(cap)) if cap < *qty => {
                            record_event(self.dir, Level::Info, "Order Worker", "매수 수량 조정", Some(format!("{code} {qty}주 → {cap}주")));
                            self.session.cap_pending_buy(&mut a, cap);
                        }
                        Ok(_) => {}
                        Err(e) => {
                            self.order_failed(&a, &format!("매수가능수량 조회 실패: {e:#}"));
                            self.session.pause_buys();
                            continue;
                        }
                    }
                }
            }
            let res = match &a {
                Action::BuyAmount { code, budget } if self.settings.market == Market::Btc => self.broker.amount_buy(code, budget.floor() as u64, self.times.force_close).await,
                Action::Sell { code, qty, .. } if self.settings.market == Market::Btc => self.broker.fractional_sell(code, *qty).await,
                Action::BuyAmount { .. } if now < Market::Us.open() || now >= self.times.force_close => Err(Rejected("소수점 진입 시간 종료".into()).into()),
                Action::BuyAmount { code, budget } => match self.broker.usd_buying_power().await {
                    Ok(cash) => match self.settings.us.fractional_cents(*budget, cash) {
                        Some(cents) => self.broker.amount_buy(code, cents, self.times.force_close).await,
                        None => Err(Rejected("소수점 매수 가능 금액이 최소 금액 미만이거나 설정이 잘못되었습니다".into()).into()),
                    },
                    Err(e) => Err(Rejected(format!("매수가능금액 조회 실패: {e:#}")).into()),
                },
                Action::Sell { code, qty, .. } if self.settings.market.zone() == config::Zone::Us
                    && (qty.is_fractional() || fractional_plan(self.settings, self.session.plan()) && self.session.plan().instrument.as_ref().is_some_and(|i| &i.code == code)) => {
                    if now >= config::fractional_deadline() || now < Market::Us.open() {
                        self.session.finish_pending(&a);
                        continue;
                    }
                    self.broker.fractional_sell(code, *qty).await
                }
                Action::Buy { code, qty } => match buy_limit {
                    Some(Ok(price)) => self.broker.limit_buy(code, *qty, *price).await,
                    Some(Err(e)) => Err(Rejected(format!("지정가를 정하지 못해 주문하지 않음: {e:#}")).into()),
                    None => self.broker.market_buy(code, *qty).await,
                },
                Action::Sell { code, qty, .. } => match qty.whole() { Some(q) => self.broker.market_sell(code, q).await, None => Err(Rejected("소수점 매도 미지원".into()).into()) },
            };
            match res {
                Ok(order_id) => {
                    record_event(self.dir, Level::Info, "Order Worker", "주문 접수", Some(format!("{a:?}, 주문번호 {order_id}")));
                    let ref_price = match &a {
                        Action::Buy { code, .. } | Action::BuyAmount { code, .. } | Action::Sell { code, .. } if self.settings.market.is_btc() => self.cached_close(code),
                        _ => None,
                    };
                    self.pending = Some(Pending { action: a, order_id: Some(order_id), filled: 0.into(), ticks: 0, ref_price });
                }
                Err(e) if e.downcast_ref::<Rejected>().is_some() => self.order_failed(&a, &format!("{e:#}")),
                Err(e) => self.order_unknown(a, &format!("{e:#}")),
            }
        }
    }

    /// 시가는 진입 시작 전에 본 첫 지수 봉일 때만 믿는다. 아니면 0(판단 틀림 검사 생략).
    fn index_open(&self) -> f64 {
        self.index.values().next().filter(|b| b.time < self.times.entry_start).map_or(0.0, |b| b.open)
    }

    /// 잔고를 다시 읽어 이월분이 있으면 세션에 넘기고 그 종목 분봉을 받기 시작한다.
    async fn retry_positions(&mut self) {
        let positions = match self.broker.positions().await {
            Ok(p) => p,
            Err(e) => return self.error("Broker API", format!("잔고 재조회 실패: {e:#}")),
        };
        self.positions_unknown = false;
        let Some(p) = pick_carry(positions, self.settings, self.notify) else { return };
        (self.notify)(&format!("잔고를 다시 읽었습니다. 이월분 {} {}주를 정리합니다", p.code, p.qty));
        self.session.adopt_holding(&p.code, Holding { entry_price: p.avg_price, qty: p.qty });
        if overnight_carry(self.dir, self.date, &p, self.notify) {
            self.session.mark_overnight();
        }
        self.carryover = true;
        self.feed_code.get_or_insert(p.code);
    }

    /// 장 마감 동시호가 야간 매수(SDT-DEC-45). `buy_time`~`buy_deadline` 사이 틱에서 한 번 판정한다.
    async fn overnight_tick(&mut self, now: NaiveTime) {
        let Some(o) = self.settings.overnight.clone().filter(|o| o.enabled) else { return };
        if self.overnight_done {
            return;
        }
        let (start, deadline) = match (parse_hm(&o.buy_time), parse_hm(&o.buy_deadline)) {
            (Ok(s), Ok(d)) => (s, d),
            _ => return self.overnight_skip(format!("매수 시각 설정을 읽지 못함: {} ~ {}", o.buy_time, o.buy_deadline)),
        };
        if now < start {
            return;
        }
        if self.settings.market != Market::Kr || self.settings.mode != TradingMode::Live || self.broker.mixed_account() {
            self.overnight_done = true;
            return;
        }
        if self.morning.decision == (Decision::Rest { reason: RestReason::NotTradingDay }) {
            return self.overnight_skip("휴장일".into());
        }
        if crate::overnight::skips_tonight(o.skip_friday, self.date) {
            return self.overnight_skip("금요일(주말 밤은 사지 않음)".into());
        }
        if self.shutting_down {
            return self.overnight_skip("엔진 끄기 요청".into());
        }
        match config::load_state(self.dir) {
            Ok(st) if st.stopped_on == Some(self.date) => return self.overnight_skip("오늘 중지".into()),
            Ok(st) if st.halted => return self.overnight_skip("월 손실 정지".into()),
            Ok(_) => {}
            Err(e) => return self.overnight_skip(format!("상태 파일을 읽지 못함: {e:#}")),
        }
        let flat = self.session.holding().is_none() && self.session.carry().is_none() && self.pending.is_none() && !self.positions_unknown;
        if !flat {
            if now >= deadline {
                self.overnight_skip(format!("{}까지 데이트레이딩 정리가 끝나지 않음", o.buy_deadline));
            }
            return;
        }
        if now > deadline {
            return self.overnight_skip(format!("매수 마감 {} 지남", o.buy_deadline));
        }
        let budget = self.settings.daily_budget_krw as f64;
        match journal::load_all(self.dir) {
            Ok(h) if overnight_month_pnl(&h, self.settings.mode, self.date) <= -budget * o.monthly_stop_pct / 100.0 => {
                return self.overnight_skip(format!("이번 달 야간 손실이 예산의 {}%에 닿음", o.monthly_stop_pct));
            }
            Ok(_) => {}
            Err(e) => return self.overnight_skip(format!("일지를 읽지 못함: {e:#}")),
        }
        let rows = match self.broker.daily_bars(&o.code, self.date, o.lookback_nights + 1).await {
            Ok(r) => r,
            Err(e) => return self.overnight_skip(format!("일봉 조회 실패: {e:#}")),
        };
        let limit = match self.broker.last_price(&o.code).await.and_then(|p| config::kr_limit_price(p, self.settings.kr_limit_offset_pct)) {
            Ok(p) => p,
            Err(e) => return self.overnight_skip(format!("지정가를 정하지 못함: {e:#}")),
        };
        let size = match crate::overnight::sizing(&rows, budget, limit, o.target_vol_pct, o.lookback_nights) {
            Ok(s) => s,
            Err(e) => return self.overnight_skip(format!("수량 계산 실패: {e:#}")),
        };
        let qty = match self.broker.kr_cash_qty(&o.code, Some(limit), self.settings.fee_rate).await {
            Ok(Some(cap)) => size.qty.min(cap),
            Ok(None) => size.qty,
            Err(e) => return self.overnight_skip(format!("매수가능수량 조회 실패: {e:#}")),
        };
        let why = format!("밤 변동성 {:.2}%, 투입 {:.0}%, {}주 @{limit}", size.sigma_pct, size.weight * 100.0, qty);
        if qty == 0 {
            return self.overnight_skip(format!("1주 미만({why})"));
        }
        self.overnight_done = true;
        match self.broker.limit_buy(&o.code, qty, limit).await {
            Ok(order_id) => {
                record_event(self.dir, Level::Info, "Overnight", "야간 매수 주문", Some(format!("{} {why}, 주문번호 {order_id}", o.code)));
                (self.notify)(&format!("야간 매수 주문 {} ({why})", o.code));
                self.overnight = Some(OvernightOrder { code: o.code, order_id, qty, filled: 0, amount: 0.0 });
            }
            Err(e) => {
                self.error("Overnight", format!("야간 매수 주문 실패 {}: {e:#}", o.code));
                (self.notify)(&format!("야간 매수 주문 실패 {}: {e:#}", o.code));
            }
        }
    }

    /// 15:31 체결 확인: 남은 잔량은 취소를 요청하고 결과를 알린다.
    async fn overnight_confirm(&mut self) {
        self.reconcile().await;
        self.cancel_overnight().await;
        let Some(o) = self.overnight.clone() else { return };
        if o.filled == 0 && o.qty == 0 {
            return; // 재시작 뒤 지켜보기만 했고 체결이 없다
        }
        if o.filled == 0 {
            (self.notify)(&format!("야간 매수 미체결 {} {}주. 오늘 밤은 보유하지 않습니다", o.code, o.qty));
            return;
        }
        let m = &self.settings.mapping;
        let label = crate::slack::label([&m.up, &m.down, &m.sideways].into_iter().find(|i| i.code == o.code).map_or("", |i| i.name.as_str()), &o.code);
        (self.slack)(&crate::slack::fill_text(Market::Kr, Side::Buy, &label, o.filled, o.amount / o.filled as f64));
        record_event(self.dir, Level::Info, "Overnight", "야간 매수 확정", Some(format!("{} {}/{}주", o.code, o.filled, o.qty)));
    }

    async fn cancel_overnight(&mut self) {
        let Some(o) = self.overnight.as_ref().filter(|o| o.filled < o.qty && !o.order_id.is_empty()) else { return };
        let id = o.order_id.clone();
        if let Err(e) = self.broker.cancel_order(&id).await {
            self.error("Overnight", format!("야간 매수 잔량 취소 실패 {id}: {e:#}"));
        }
    }

    fn overnight_skip(&mut self, why: String) {
        self.overnight_done = true;
        record_event(self.dir, Level::Info, "Overnight", "야간 매수 안 함", Some(why));
    }

    /// 매매를 마친 뒤(주문이 늦지 않게) 국장 비교용 분봉을 모은다. 매매가 일찍 끝난 틱에도 모은다.
    async fn tick(&mut self, now: NaiveTime) {
        self.trade_tick(now).await;
        if self.collects() {
            self.collect(now).await;
        }
    }

    async fn trade_tick(&mut self, now: NaiveTime) {
        if self.positions_unknown {
            self.retry_positions().await;
        }
        if self.applied.is_none() {
            self.applied = self.fills_baseline().await;
            if self.applied.is_none() {
                return; // 체결 기준 없이 주문하면 이중 반영된다
            }
        }
        self.reconcile().await;
        self.check_pending().await;
        let timed_exit = self.session.timed_exit(now);
        if !timed_exit.is_empty() {
            self.execute(timed_exit, now, None).await;
            self.update_view(now);
            return;
        }

        let fractional = fractional_plan(self.settings, self.session.plan());
        if self.settings.market.zone() == config::Zone::Us && now >= config::fractional_deadline() && !self.fractional_carry_notified {
            if let Some((code, h)) = [self.session.holding(), self.session.carry()].into_iter().flatten()
                .find(|(code, h)| h.qty.is_fractional() || (fractional && self.session.plan().instrument.as_ref().is_some_and(|i| i.code == *code))) {
                (self.notify)(&format!("소수점 주문 접수 종료. {code} {}주는 이월하며 다음 거래일 개장 후 정리합니다", h.qty));
                self.fractional_carry_notified = true;
            }
        }
        if fractional && now >= self.times.force_close {
            let actions = self.session.end_day(ExitReason::ForceClose);
            self.execute(actions, now, None).await;
        }

        let mut market_data_ok = match self.broker.index_minute_bars().await {
            Ok(bars) => {
                self.index.extend(bars.into_iter().map(|b| (b.time, b)));
                self.view.lock().unwrap().broker_ok = Some(true);
                true
            }
            Err(e) => {
                self.error("Market Data", format!("지수 분봉 조회 실패(판단 틀림 검사 생략): {e:#}"));
                false
            }
        };
        if let Some(code) = self.feed_code.clone() {
            match self.broker.minute_bars(&code).await {
                Ok(m) => {
                    if !m.name.is_empty() {
                        self.feed_name = m.name;
                    }
                    self.bars.extend(m.bars.into_iter().map(|b| (b.time, b)));
                }
                Err(e) => {
                    self.error("Market Data", format!("{code} 분봉 조회 실패: {e:#}"));
                    market_data_ok = false;
                }
            }
        }
        self.view.lock().unwrap().market_data_ok = Some(market_data_ok);
        let from = self.fed_until.map_or(Bound::Unbounded, Bound::Excluded);
        // 진행 중인 봉은 한 번만 넣으면 이후 값이 반영되지 않으므로 완성된 봉만 넣는다. 강제 정리 시각부터는 늦지 않게 현재 봉도 넣는다.
        let to = if now >= self.times.force_close { Bound::Included(now) } else { Bound::Excluded(now) };
        // 재계획으로 fed_until이 now까지 왔으면 범위가 비고, 양끝 제외 범위는 BTreeMap이 패닉한다.
        let mut new: Vec<Bar> = if self.fed_until.is_some_and(|f| f >= now) { vec![] } else { self.bars.range((from, to)).map(|(_, b)| b.clone()).collect() };
        // 밀린 완성 봉으로 진입해도 수량과 주문에는 같은 최신 지정가를 쓴다.
        let buy_limit = if new.is_empty() { None } else { self.buy_limit_price().await };
        let price = buy_limit.as_ref().and_then(|p| p.as_ref().ok()).copied();
        // 동시호가나 조회 실패로 새 봉이 없어도 강제 정리·매도 재시도는 매 틱 돌아야 한다.
        if new.is_empty() && now >= self.times.force_close {
            if let Some(c) = self.bars.values().next_back().map(|b| b.close).or(self.prev_close) {
                new.push(Bar { time: now, open: c, high: c, low: c, close: c, volume: 0 });
            }
        }
        self.check_volume(now);
        let index_open = self.index_open();
        let index_last = self.index.values().next_back().map_or(0.0, |b| b.close);
        for bar in new {
            self.fed_until = Some(bar.time);
            let (ended, base) = (self.session.ended(), self.session.day_open());
            if fractional && now >= self.times.force_close { continue; }
            let actions = self.session.on_bar_with_buy_limit(&bar, index_open, index_last, price);
            if ended.is_none() && self.session.ended() == Some(ExitReason::Invalidated) {
                let base = self.session.invalidation_base(index_open);
                let label = if base == index_open { "지수 시가" } else { "재계획 기준 지수" };
                let mut msg = format!("판단 틀림으로 오늘 거래 종료: {label} {base:.2} → 현재 {index_last:.2} ({:+.2}%)", (index_last / base - 1.0) * 100.0);
                if awaiting_midday(self.session.ended(), self.midday_check().is_ok(), self.midday_outcome.is_some(), bar.time, self.midday_plan) {
                    msg += &format!(" · {} 정오 재판단에서 재개될 수 있습니다", self.midday_plan.format("%H:%M"));
                }
                log::warn!("{msg}");
                (self.notify)(&msg);
            }
            if base.is_none() {
                self.log_base();
            }
            self.execute(actions, now, buy_limit.as_ref()).await;
        }
        if !self.midday_context_done && now >= self.midday_context {
            self.midday_context_done = true;
            self.write_midday_context(now);
        }
        if self.midday_outcome.is_none() && now >= self.midday_plan {
            self.run_midday_plan(now).await;
        }
        self.update_view(now);
    }

    /// 거래량 진입 조건(비트코인 엔진)을 세션에 넣는다. 업비트는 KRW-BTC(지수 분봉), ETF는 계획 종목 거래량을 본다.
    fn check_volume(&mut self, now: NaiveTime) {
        let Some(gate) = &self.settings.volume_gate else { return };
        let name = match self.settings.market {
            Market::BtcUs => match &self.feed_code {
                Some(code) => code.clone(),
                None => return,
            },
            market => index_bars_name(market).to_string(),
        };
        if self.volume_history.as_ref().is_none_or(|(n, _)| *n != name) {
            self.volume_history = Some((name.clone(), volume_history(self.dir, self.date, &name, gate.lookback_days)));
        }
        let recent = if self.settings.market == Market::BtcUs { &self.bars } else { &self.index };
        let ok = volume_ok(recent, &self.volume_history.as_ref().expect("loaded above").1, now, gate);
        if self.volume_state != Some(ok) {
            let msg = match ok {
                Some(true) => "거래량 회복, 진입 가능",
                Some(false) => "거래량 부족, 신규 진입 보류",
                None => "거래량 비교 기록 없음, 조건 없이 진행",
            };
            record_event(self.dir, Level::Info, "Strategy Engine", msg, Some(format!("{name} {now}")));
            self.volume_state = Some(ok);
        }
        self.session.set_volume_ok(ok.unwrap_or(true));
    }

    fn add_collected(&mut self, name: &str, bars: impl IntoIterator<Item = Bar>) {
        self.collection.entry(name.to_string()).or_default().extend(bars.into_iter().map(|b| (b.time, b)));
    }

    async fn collect(&mut self, now: NaiveTime) {
        let index_name = index_bars_name(self.settings.market);
        match self.broker.comparison_index_bars().await {
            // 매매용 지수가 곧 1분봉이다(실전).
            None => self.add_collected(index_name, self.index.values().cloned().collect::<Vec<_>>()),
            Some(Ok(bars)) => self.add_collected(index_name, bars),
            Some(Err(e)) => record_event(self.dir, Level::Warn, "Market Data", &format!("KOSPI200 비교용 분봉 조회 실패: {e:#}"), None),
        }
        for code in comparison_codes(self.settings) {
            if self.feed_code.as_ref() == Some(&code) {
                self.add_collected(&code, self.bars.values().cloned().collect::<Vec<_>>());
                continue;
            }
            match self.broker.minute_bars(&code).await {
                Ok(m) => self.add_collected(&code, m.bars),
                Err(e) => record_event(self.dir, Level::Warn, "Market Data", &format!("{code} 비교용 분봉 조회 실패: {e:#}"), None),
            }
        }
        self.backfill(now).await;
        let interval = chrono::Duration::minutes(self.settings.bars_save_interval_min.into());
        if self.collection_saved_at.is_none_or(|t| now - t >= interval) {
            self.save_collection("분봉 중간 저장 실패");
            self.collection_saved_at = Some(now);
        }
    }

    /// 빠진 종목 분봉을 개장까지 거슬러 채운다. 틱마다 설정한 조회 횟수까지만 한다.
    /// 업종 분봉 API는 과거 시각 조회가 없어 KOSPI200은 채우지 않는다.
    async fn backfill(&mut self, now: NaiveTime) {
        let minute = chrono::Duration::minutes(1);
        let (open, to) = (self.settings.market.open(), (now - minute).min(self.times.force_close));
        let mut budget = self.settings.backfill_pages_per_tick;
        for code in comparison_codes(self.settings) {
            while budget > 0 {
                let mut have = self.backfilled.get(&code).cloned().unwrap_or_default();
                have.extend(self.collection.get(&code).into_iter().flat_map(|m| m.keys().copied()));
                let Some(&(_, end)) = missing_ranges(&have, open, to).last() else { break };
                budget -= 1;
                match self.broker.minute_bars_at(&code, end).await {
                    Ok(m) => {
                        // KIS 한 쪽은 최대 30건이라, 빈 쪽이면 그 30분 동안 체결이 없었다고 본다.
                        let mut m_from = m.bars.first().map_or(end - chrono::Duration::minutes(29), |b| b.time.min(end));
                        let done = self.backfilled.entry(code.clone()).or_default();
                        while m_from <= end {
                            done.insert(m_from);
                            m_from += minute;
                        }
                        self.add_collected(&code, m.bars);
                    }
                    Err(e) => {
                        record_event(self.dir, Level::Warn, "Market Data", &format!("{code} 빠진 분봉 조회 실패: {e:#}"), None);
                        return; // 다음 틱에 다시 시도한다
                    }
                }
            }
        }
    }

    fn save_collection(&self, failure: &str) {
        let day_dir = self.dir.join("bars").join(self.date.to_string());
        for (name, bars) in &self.collection {
            if let Err(e) = save_bars(&day_dir, name, bars) {
                record_event(self.dir, Level::Error, "Storage", failure, Some(format!("{name}: {e:#}")));
            }
        }
    }

    /// 즉시 진입과 15분 돌파 진입 비교용 분봉은 국장 엔진이 각자 자기 폴더에 모은다.
    fn collects(&self) -> bool {
        self.settings.market == Market::Kr
    }

    /// 개장~강제 청산 사이 누락을 `gaps.json`에 남긴다. 하나라도 비면 그날은 검증 불가다.
    fn write_gap_report(&self, day_dir: &Path) {
        let (from, to) = (self.settings.market.open(), self.times.force_close);
        let names = std::iter::once(index_bars_name(self.settings.market).to_string()).chain(comparison_codes(self.settings));
        let missing: BTreeMap<String, Vec<(NaiveTime, NaiveTime)>> = names
            .map(|name| {
                let have = self.collection.get(&name).map(|m| m.keys().copied().collect()).unwrap_or_default();
                (name, missing_ranges(&have, from, to))
            })
            .collect();
        let verifiable = missing.values().all(Vec::is_empty);
        let report = serde_json::json!({
            "date": self.date,
            "window": [from, to],
            "status": if verifiable { "검증 가능" } else { "검증 불가" },
            "missing": missing,
        });
        if let Err(e) = storage::write_json_atomic(&day_dir.join("gaps.json"), &report) {
            record_event(self.dir, Level::Error, "Storage", "분봉 누락 기록 저장 실패", Some(format!("{e:#}")));
        }
        if !verifiable {
            let detail = missing
                .iter()
                .filter(|(_, r)| !r.is_empty())
                .map(|(n, r)| format!("{n} {}", r.iter().map(|(a, b)| format!("{}–{}", a.format("%H:%M"), b.format("%H:%M"))).collect::<Vec<_>>().join(", ")))
                .collect::<Vec<_>>()
                .join(" / ");
            record_event(self.dir, Level::Warn, "Market Data", "분봉 누락으로 전략 비교 검증 불가", Some(detail));
        }
    }

    fn log_base(&self) {
        if let (Some(x), Some(Instrument { strategy: StrategyKind::RangeRevert { band_pct }, .. })) = (self.session.day_open(), &self.session.plan().instrument) {
            log::info!("기준가 {x} → 매수 기준 {:.2} / 매도 기준 {x}", x * (1.0 - band_pct / 100.0));
        }
    }

    fn midday_check(&self) -> Result<(), String> {
        if self.shutting_down {
            return Err("엔진 끄는 중".into());
        }
        let st = config::load_state(self.dir).map_err(|e| format!("상태 파일을 읽지 못함: {e:#}"))?;
        let daily_loss_krw = self.settings.risk.daily_loss_pct / 100.0 * self.morning.budget_krw as f64;
        midday_eligible(self.session.ended(), &self.morning.decision, self.startup, st.halted, st.stopped_on == Some(self.date), self.session.realized_pnl(), daily_loss_krw)
    }

    fn midday_observation_check(&self) -> Result<(), String> {
        if self.morning.decision.rested_instrument().is_some() {
            return Ok(()); // 이 경우 midday_decide는 원투표만 기록한다.
        }
        self.midday_check()
    }

    fn published_kr_index(&self) -> Option<f64> {
        let path = self.shared_dir.join("context/midday.json");
        match storage::read_json::<context::MiddayContext>(&path) {
            Ok(Some(c)) if c.date == self.date
                && c.generated_at >= self.settings.market.at(self.date, self.midday_context)
                && c.generated_at <= self.midday_deadline =>
                c.market_now.index.filter(|v| v.is_finite() && *v > 0.0),
            Ok(_) => None,
            Err(e) => {
                self.error("Storage", format!("정오 채점 기준 읽기 실패: {e:#}"));
                None
            }
        }
    }

    /// 정오 모델이 읽을 상황 파일. 실패해도 12:50 단계는 그대로 간다.
    fn write_midday_context(&self, now: NaiveTime) {
        let path = self.shared_dir.join("context").join("midday.json");
        if let Err(why) = self.midday_observation_check() {
            log::info!("정오 상황 파일 생략: {why}");
            // 지난 거래일 파일이 남아 있으면 정오 모델이 그것을 오늘 상황으로 읽는다. 오늘 파일은 다른 엔진이 쓴 것이라 둔다.
            let today = storage::read_json::<serde_json::Value>(&path).ok().flatten().is_some_and(|v| v["date"] == self.date.to_string());
            if !today {
                match std::fs::remove_file(&path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => self.error("Trading Engine", format!("이전 정오 상황 파일 삭제 실패: {e}")),
                    _ => {}
                }
            }
            return;
        }
        if !(self.may_write)(ContextWrite::Midday) {
            return;
        }
        // 이미 모델이 읽었을 수 있는 오늘의 기준값은 재시작해도 유지한다.
        if self.settings.market == Market::Kr && self.published_kr_index().is_some() {
            return;
        }
        let pct = |v: Option<f64>, base: Option<f64>| v.zip(base.filter(|b| *b > 0.0)).map(|(v, b)| (v / b - 1.0) * 100.0);
        let last = self.bars.values().next_back().map(|b| b.close);
        let index = self.index.values().next_back().map(|b| b.close);
        let c = context::MiddayContext {
            schema_version: 1,
            date: self.date,
            generated_at: self.settings.market.at(self.date, now),
            morning: context::MorningSummary { decision_label: context::decision_label(&self.morning.decision), judgments: self.judgments.clone() },
            position: self.session.holding().map(|(code, h)| context::PositionView {
                code: code.into(),
                qty: h.qty,
                avg_price: h.entry_price,
                unrealized_pct: self.unrealized_pct(),
            }),
            fills: self.session.fills().to_vec(),
            realized_pnl_krw: self.session.realized_pnl(),
            entries_used: self.session.entries(),
            ended: self.session.ended(),
            market_now: context::MarketNow {
                index,
                index_vs_open_pct: pct(index, Some(self.index_open())),
                instrument_code: self.feed_code.clone(),
                instrument_price: last,
                instrument_vs_open_pct: pct(last, self.bars.values().next().map(|b| b.open)),
            },
        };
        if let Err(e) = context::write_midday(self.shared_dir, &c) {
            self.error("Trading Engine", format!("정오 상황 파일 저장 실패: {e:#}"));
            (self.notify)(&format!("정오 상황 파일 저장 실패: {e:#}"));
        }
    }

    async fn run_midday_plan(&mut self, now: NaiveTime) {
        // 재계획 시세. 모의는 지수 일봉 오늘 행의 현재가, 실전은 마지막 분봉 종가다.
        self.replan_index = self.index.values().next_back().map(|b| b.close).filter(|v| v.is_finite() && *v > 0.0);
        self.midday_index = if self.settings.market == Market::Kr {
            self.published_kr_index()
        } else {
            self.replan_index
        };
        let mut vote = None;
        let outcome = self.midday_decide(now, &mut vote).await;
        let label = afternoon_label(&outcome, self.session.plan());
        record_event(self.dir, Level::Info, "Strategy Engine", "정오 재판단", Some(label.clone()));
        let message = midday_message(self.settings.market, &outcome, &label, self.session.plan(), vote.as_ref());
        match &vote {
            Some(v @ Decision::Trade { .. }) => (self.plan_notify)(&message, &crate::slack::plan_text(&message, v, &self.midday_judgments)),
            // 채택된 장세가 없으면 대표 모델도 없다.
            _ => (self.notify)(&message),
        }
        self.view.lock().unwrap().afternoon = Some(label);
        let persist = matches!(&outcome, MiddayOutcome::Applied { .. } | MiddayOutcome::KeptMorning { vote: Some(_), .. });
        self.midday_outcome = Some(outcome);
        if persist {
            self.save_journal(false);
        }
    }

    /// 투표까지 갔으면 결과와 무관하게 `voted`에 남긴다(알림용).
    async fn midday_decide(&mut self, now: NaiveTime, voted: &mut Option<Decision>) -> MiddayOutcome {
        // 건너뛰는 날도 정오 채점 기록은 남긴다.
        self.midday_judgments = load_midday_judgments(self.shared_dir, self.date, self.midday_deadline);
        log::info!("정오 판단 수집: {}개 [{}]", self.midday_judgments.len(), self.midday_judgments.iter().map(|j| j.model_id.as_str()).collect::<Vec<_>>().join(", "));
        if let Err(reason) = self.midday_observation_check() {
            return MiddayOutcome::Skipped { reason };
        }
        let resting_today = self.morning.decision.rested_instrument().is_some();
        if self.midday_judgments.is_empty() && !resting_today {
            return MiddayOutcome::KeptMorning { reason: "유효한 정오 판단 없음".into(), vote: None };
        }
        let history = match journal::load_all(self.dir) {
            Ok(h) => h,
            Err(e) => return MiddayOutcome::KeptMorning { reason: format!("일지를 읽지 못함: {e:#}"), vote: None },
        };
        let scores = rolling_scores(&journal::to_scored_midday(&history), self.settings.vote.window_days);
        let vote = decide(&self.midday_judgments, &scores, &self.settings.vote, self.settings.rest_on_weak_evidence());
        *voted = Some(vote.clone());
        if resting_today {
            let label = match &vote {
                Decision::Trade { regime, .. } => regime_ko(*regime).to_string(),
                Decision::Rest { reason } => rest_ko(reason),
            };
            return MiddayOutcome::KeptMorning { reason: format!("정오 {label} · 오전 횡보 판단으로 쉼"), vote: Some(vote) };
        }
        let plan = with_fraction(self.broker, self.settings, plan_for(self.settings, self.date, vote.clone())).await;
        // 쉬는 장 유형으로 바뀌면 오전 보유분을 정리하도록 쉼 계획으로 갈아탄다.
        let rest_switch = matches!(plan.decision, Decision::Rest { reason: RestReason::RegimeRest { .. } }) && matches!(self.session.plan().decision, Decision::Trade { .. });
        if let (Decision::Rest { reason }, false) = (&plan.decision, rest_switch) {
            return MiddayOutcome::KeptMorning { reason: rest_ko(reason), vote: plan.decision.rested_instrument().map(|_| vote) };
        }
        let decision = plan.decision.clone();
        match self.apply_replan(plan, now).await {
            Ok(()) => MiddayOutcome::Applied { decision, instrument: self.session.plan().instrument.clone() },
            Err(ReplanRefusal::SameRegime) => MiddayOutcome::KeptMorning { reason: "오전과 같은 장 유형".into(), vote: None },
            Err(ReplanRefusal::DailyLossLimit) => MiddayOutcome::Refused { reason: exit_ko(ExitReason::DailyLossLimit).into() },
        }
    }

    /// 세션을 새 계획으로 바꾸고 나온 매도를 낸다. 이후 새 종목 분봉을 받는다(옛 보유분 매도 재시도도 이 분봉으로 돈다).
    async fn apply_replan(&mut self, plan: DayPlan, now: NaiveTime) -> Result<(), ReplanRefusal> {
        let fractional = fractional_plan(self.settings, &plan);
        let close = if fractional { self.settings.us.fractional_close() } else { parse_hm(&self.settings.times.force_close) }.unwrap_or(NaiveTime::MIN);
        let close = self.close_cut.map_or(close, |cut| close.min(cut));
        let amount = amount_orders(self.settings, &plan);
        let actions = self.session.replan(plan, now)?;
        if self.settings.market == Market::Kr && self.settings.mode == TradingMode::Live && now >= self.midday_plan {
            self.session.limit_afternoon_range(self.settings.kr_afternoon_hold_minutes);
        }
        self.times.force_close = close;
        self.session.configure_orders(amount, close);
        // 새 전략의 기준가는 replan 뒤 첫 분봉이다. 그 전 분봉(오전 쉼이라 안 넣었거나 조회 실패로 밀린 것)은 넣지 않는다.
        self.fed_until = Some(self.fed_until.map_or(now, |f| f.max(now)));
        let code = self.session.plan().instrument.as_ref().map(|i| i.code.clone());
        if code.is_some() && code != self.feed_code {
            self.prev_close = self.bars.values().next_back().map(|b| b.close).or(self.prev_close);
            if let Some(old) = self.feed_code.take() {
                if let Err(e) = save_bars(&self.dir.join("bars").join(self.date.to_string()), &old, &std::mem::take(&mut self.bars)) {
                    record_event(self.dir, Level::Error, "Storage", "분봉 저장 실패", Some(format!("{old}: {e:#}")));
                }
            }
            self.feed_code = code;
            self.feed_name.clear();
        }
        self.execute(actions, now, None).await;
        Ok(())
    }

    async fn user_stop(&mut self, now: NaiveTime) {
        mark_stopped(self.dir, self.date, self.notify);
        self.reconcile().await;
        if let Some(p) = self.pending.take() {
            self.cancel_and_fail(p, "오늘 중지로 취소").await;
        }
        let actions = self.session.user_stop();
        self.execute(actions, now, None).await;
        self.cancel_overnight().await; // 중지·끄기는 마감 체결 전에 야간 주문도 거둔다
        self.update_view(now);
    }

    /// 세션에 남은 보유·주문이 없고 계좌에도 매핑 종목이 없으면 정리가 끝난 것이다. 잔고를 못 읽으면 아직이다.
    async fn flat(&mut self) -> bool {
        if self.session.holding().is_some() || self.session.carry().is_some() || self.pending.is_some() || self.positions_unknown {
            return false;
        }
        match self.broker.positions().await {
            Ok(p) => pick_carry(p, self.settings, &|_: &str| {}).is_none(),
            Err(e) => {
                self.error("Broker API", format!("정리 확인용 잔고 조회 실패: {e:#}"));
                false
            }
        }
    }

    /// 받는 분봉이 보유 종목의 것일 때만 계산한다.
    fn unrealized_pct(&self) -> Option<f64> {
        let (code, h) = self.session.holding()?;
        let last = self.bars.values().next_back().map(|b| b.close)?;
        (Some(code) == self.feed_code.as_deref()).then(|| (last / h.entry_price - 1.0) * 100.0)
    }

    fn resume_check(&self, now: NaiveTime) -> Result<bool, String> {
        // 매 틱 불리므로 해당 없는 날은 상태 파일을 읽기 전에 숨긴다.
        if trading_now(self.session.holding().is_some(), self.session.ended(), &self.session.plan().decision) {
            return Ok(false);
        }
        let st = config::load_state(self.dir).map_err(|e| format!("상태 파일을 읽지 못함: {e:#}"))?;
        resume_allowed(&ResumeFacts {
            mode: self.settings.mode,
            now,
            times: &self.times,
            startup: self.startup,
            halted: st.halted,
            ended: self.session.ended(),
            decision: &self.session.plan().decision,
            holding: self.session.holding().is_some(),
            realized_pnl: self.session.realized_pnl(),
            daily_loss_krw: self.settings.risk.daily_loss_pct / 100.0 * self.morning.budget_krw as f64,
            entries: self.session.entries(),
            max_entries: self.settings.risk.max_entries_per_day,
            entries_blocked: self.session.entries_blocked(),
            budget_krw: self.settings.daily_budget_krw,
            positions_unknown: self.positions_unknown,
            monthly_checked: self.monthly_checked,
        })
    }

    /// 모의 전용 수동 재개(설계 4.6). 가장 최근 판단 세트로 투표해 재계획한다.
    async fn manual_resume(&mut self, now: NaiveTime) -> Result<String, String> {
        if !self.resume_check(now)? {
            return Err("거래 중이거나 재개할 수 있는 시간이 아닙니다".into());
        }
        let history = journal::load_all(self.dir).map_err(|e| format!("일지를 읽지 못함: {e:#}"))?;
        let midday = load_midday_judgments(self.shared_dir, self.date, self.midday_deadline);
        let (set, judgments, scored) = if midday.is_empty() {
            ("오전", self.judgments.clone(), journal::to_scored(&history))
        } else {
            ("정오", midday, journal::to_scored_midday(&history))
        };
        let scores = rolling_scores(&scored, self.settings.vote.window_days);
        let plan = plan_for(self.settings, self.date, decide(&judgments, &scores, &self.settings.vote, self.settings.rest_on_weak_evidence()));
        if let Decision::Rest { reason } = &plan.decision {
            return Err(format!("{set} 판단 투표 결과 쉼({})", rest_ko(reason)));
        }
        let label = plan_label(&plan);
        self.apply_replan(plan, now).await.map_err(|r| match r {
            ReplanRefusal::SameRegime => "이미 같은 장 유형으로 거래 중".to_string(),
            ReplanRefusal::DailyLossLimit => exit_ko(ExitReason::DailyLossLimit).to_string(),
        })?;
        self.manual_resumes.push(now);
        let msg = format!("거래 재개({set} 판단): {label}");
        record_event(self.dir, Level::Info, "Trading Engine", &msg, None);
        (self.notify)(&msg);
        self.view.lock().unwrap().afternoon = Some(format!("수동 재개 {} {label}", now.format("%H:%M")));
        self.update_view(now);
        Ok(msg)
    }

    fn chart_view(&self, now: NaiveTime) -> Option<ChartView> {
        let code = self.feed_code.clone()?;
        let instrument = self.session.plan().instrument.as_ref().filter(|i| i.code == code);
        let holding = self.session.holding().filter(|(c, _)| *c == code).map(|(_, h)| h);
        Some(ChartView {
            name: instrument.map(|i| i.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| self.feed_name.clone()),
            // 분봉이 끊기면 엔진이 돌아도 갱신 시각이 멈춰 보이게 한다
            updated_at: self.bars.keys().next_back().copied().unwrap_or(now),
            bars: self.bars.values().cloned().collect(),
            lines: chart_lines(instrument.map(|i| &i.strategy), self.session.day_open(), holding, self.settings.risk.per_trade_stop_pct)
                .into_iter()
                .chain(holding.and_then(|h| trailing_line(self.session.trailing_peak(), h, &self.settings.risk)))
                .collect(),
            fills: self.session.fills().iter().filter(|f| f.code == code).cloned().collect(),
            code,
        })
    }

    fn update_view(&self, now: NaiveTime) {
        let plan_code = self.session.plan().instrument.as_ref().map(|i| i.code.as_str());
        let unrealized = self.unrealized_pct();
        let resume = self.resume_check(now);
        let midday_eligible = self.midday_observation_check().is_ok();
        let record = self.view_record();
        let chart = self.chart_view(now);
        let mut v = self.view.lock().unwrap();
        v.chart = chart;
        v.api_latency_ms = self.broker.api_latency_ms();
        v.day_record = Some(record);
        v.midday_eligible = midday_eligible;
        (v.can_resume, v.resume_block) = match resume {
            Ok(ok) => (ok, None),
            Err(why) => (false, Some(why)),
        };
        (v.status, v.unrealized_pct) = match (self.session.holding(), self.session.ended()) {
            (Some((code, _)), None) if Some(code) != plan_code => ("갈아타는 중".into(), unrealized),
            (Some(_), _) => ("보유 중".into(), unrealized),
            (None, Some(r)) if awaiting_midday(Some(r), midday_eligible, self.midday_outcome.is_some(), now, self.midday_plan) => ("정오 재판단 대기".into(), None),
            (None, Some(r)) => (format!("종료({})", exit_ko(r)), None),
            (None, None) if matches!(self.session.plan().decision, Decision::Rest { .. }) => ("쉼".into(), None),
            (None, None) => ("대기".into(), None),
        };
    }

    fn record(&self) -> journal::DayRecord {
        let index_open = Some(self.index_open()).filter(|o| *o > 0.0);
        let index_close = self.index.values().next_back().map(|b| b.close).filter(|_| !self.closed_early);
        journal::DayRecord {
            date: self.date,
            judgments: self.judgments.clone(),
            plan: self.morning.clone(),
            fills: self.session.fills().to_vec(),
            exit_reason: self.session.ended(),
            realized_pnl_krw: self.session.realized_pnl(),
            carryover_pnl_krw: if self.session.is_overnight() { 0.0 } else { self.session.carryover_pnl() },
            overnight_pnl_krw: if self.session.is_overnight() { self.session.carryover_pnl() } else { 0.0 },
            overnight: self.overnight.as_ref().filter(|o| o.filled > 0)
                .map(|o| journal::OvernightBuy { code: o.code.clone(), qty: o.filled, avg_price: o.amount / o.filled as f64 }),
            index_open,
            index_close,
            actual_regime: index_open.zip(index_close).map(|(o, c)| actual_regime(o, c, self.settings.scoring.regime_threshold_pct)),
            carryover: self.carryover,
            carry_fill_costs: self.carry_fill_costs.clone(),
            exit_reasons: self.exit_reasons.clone(),
            buy_failures: self.buy_failures.clone(),
            replan_index: self.replan_index,
            mode: self.settings.mode,
            midday_judgments: self.midday_judgments.clone(),
            midday_outcome: self.midday_outcome.clone(),
            midday_index: self.midday_index,
            midday_actual_regime: self.midday_index.zip(index_close).map(|(o, c)| actual_regime(o, c, self.settings.scoring.regime_threshold_pct)),
            replan_actual_regime: self.replan_index.zip(index_close).map(|(o, c)| actual_regime(o, c, self.settings.scoring.regime_threshold_pct)),
            manual_resumes: self.manual_resumes.clone(),
        }
    }

    /// 첫 읽기에 성공한 앞 기록을 고정해 저장을 반복해도 체결이 중복되지 않는다.
    fn save_journal(&mut self, at_close: bool) -> Option<journal::DayRecord> {
        if self.prior_record.is_err() {
            self.prior_record = journal::load_day(self.dir, self.date);
        }
        let mut current = self.record();
        if !at_close {
            // 장중 저장은 마지막 분봉을 종가로 채점하지 않는다(정오 채점이 일지를 읽는다).
            (current.index_close, current.actual_regime, current.midday_actual_regime) = (None, None, None);
        }
        let mut record = match &self.prior_record {
            Ok(Some(prev)) => journal::merge_same_day(prev.clone(), current),
            Ok(None) => current,
            Err(e) => {
                if at_close {
                    record_event(self.dir, Level::Error, "Storage", "마감 일지 저장 실패", Some(format!("{e:#}")));
                    (self.notify)(&format!("마감 일지에 체결을 저장하지 못했습니다. 기존 일지 파일을 확인하세요: {e:#}"));
                } else if !self.journal_read_error_reported {
                    self.journal_read_error_reported = true;
                    record_event(self.dir, Level::Error, "Storage", "기존 일지 조회 실패", Some(format!("{e:#}")));
                    (self.notify)(&format!("오늘 일지를 읽지 못했습니다. 다음 저장 때 다시 읽습니다: {e:#}"));
                }
                return None;
            }
        };
        if at_close {
            // 재시작한 실행의 기준값이 아니라 합친 기록의 시가·정오 지수로 채점한다.
            let th = self.settings.scoring.regime_threshold_pct;
            let open = record.index_open.zip(record.index_close).map(|(o, c)| actual_regime(o, c, th));
            let midday = record.midday_index.zip(record.index_close).map(|(o, c)| actual_regime(o, c, th));
            let replan = record.replan_index.zip(record.index_close).map(|(o, c)| actual_regime(o, c, th));
            (record.actual_regime, record.midday_actual_regime, record.replan_actual_regime) = (open, midday, replan);
        }
        if let Err(e) = journal::save_day(self.dir, &record) {
            record_event(self.dir, Level::Error, "Storage", "일지 저장 실패", Some(format!("{e:#}")));
            (self.notify)(&format!("일지 저장 실패: {e:#}"));
            return None;
        }
        Some(record)
    }

    fn view_record(&self) -> journal::DayRecord {
        let mut current = self.record();
        if let Ok(Some(previous)) = &self.prior_record {
            let merged = journal::merge_same_day(previous.clone(), current.clone());
            current.fills = merged.fills;
            current.carry_fill_costs = merged.carry_fill_costs;
            current.exit_reasons = merged.exit_reasons;
            current.buy_failures = merged.buy_failures;
            current.plan = merged.plan;
            current.midday_outcome = merged.midday_outcome;
            current.realized_pnl_krw = merged.realized_pnl_krw;
            current.carryover_pnl_krw = merged.carryover_pnl_krw;
            current.overnight_pnl_krw = merged.overnight_pnl_krw;
        }
        current
    }

    fn write_retro_context(&self, record: &journal::DayRecord, day_dir: &Path, now: DateTime<FixedOffset>) -> anyhow::Result<()> {
        let read_bars = |name: &str| -> anyhow::Result<Vec<Bar>> { Ok(storage::read_json(&day_dir.join(format!("{name}.json")))?.unwrap_or_default()) };
        let s = self.settings;
        let mut day_bars = BTreeMap::new();
        for code in crate::retro::retro_codes(record, &s.mapping, &s.times) {
            let bars = read_bars(&code)?;
            day_bars.insert(code, bars);
        }
        let index_bars = read_bars(index_bars_name(s.market))?;
        let events = events::query(self.dir, s.market, record.date, record.date, None, None, None);
        let retro = crate::retro::compute(s.market, record, &day_bars, &index_bars, &events, &s.mapping, &s.risk, &s.times, s.fee_rate, s.backtest_slippage_pct);
        let c = context::RetroContext { mode: s.mode, retro, index_bars, judgments: record.judgments.clone(), midday_judgments: record.midday_judgments.clone(), actual_regime: record.actual_regime, midday_actual_regime: record.midday_actual_regime, written_at: now };
        context::write_retro(self.shared_dir, &c)
    }

    async fn finish(&mut self, now: DateTime<FixedOffset>) {
        self.reconcile().await;
        if let Some((code, h)) = self.session.holding() {
            (self.notify)(&format!("장 마감 후에도 {code} {}주가 남아 있습니다. 직접 확인하세요", h.qty));
        }
        if let Some((code, h)) = self.session.carry() {
            (self.notify)(&format!("장 마감 후에도 이월분 {code} {}주가 남아 있습니다. 직접 확인하세요", h.qty));
        }
        if self.positions_unknown {
            (self.notify)("오늘 잔고를 끝내 읽지 못했습니다. 이월 보유분이 있는지 직접 확인하세요");
        }
        let day_dir = self.dir.join("bars").join(self.date.to_string());
        if self.collects() {
            // 이월분은 매핑 종목만 받으므로 분봉 종목도 비교용 분봉에 들어 있다.
            self.save_collection("분봉 저장 실패");
            self.write_gap_report(&day_dir);
        } else {
            let feed = self.feed_code.as_ref().map(|c| (c.as_str(), &self.bars));
            for (name, bars) in std::iter::once((index_bars_name(self.settings.market), &self.index)).chain(feed) {
                if let Err(e) = save_bars(&day_dir, name, bars) {
                    record_event(self.dir, Level::Error, "Storage", "분봉 저장 실패", Some(format!("{name}: {e:#}")));
                }
            }
        }
        let Some(record) = self.save_journal(true) else { return };
        record_event(self.dir, Level::Info, "Storage", "일지 저장", Some(self.date.to_string()));
        if self.collects() {
            let day = crate::comparison::settle(self.dir, self.settings, &record, false);
            if let Err(e) = crate::comparison::save(self.dir, &day) {
                record_event(self.dir, Level::Warn, "Storage", "가상 4조합 비교 저장 실패", Some(format!("{e:#}")));
            }
        }
        if (self.may_write)(ContextWrite::Latest) {
            let written = journal::load_all(self.dir).and_then(|h| {
                context::write_latest(self.shared_dir, &context::build(&h, &self.settings.context, self.settings.vote.window_days, now))
            });
            if let Err(e) = written {
                (self.notify)(&format!("컨텍스트 파일 갱신 실패: {e:#}"));
            }
        }
        if let Err(e) = self.write_retro_context(&record, &day_dir, now) {
            record_event(self.dir, Level::Warn, "Storage", "회고 입력 저장 실패", Some(format!("{e:#}")));
        }
        self.update_view(now.time());
        self.view.lock().unwrap().day_record = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::fake::FakeBroker;
    use crate::broker::Side;
    use crate::journal::tests::judgment;
    use crate::journal::{DayRecord, MiddayOutcome};
    use crate::judgment::Regime;
    use crate::risk::ExitReason;
    use crate::storage::{read_json, write_json_atomic};
    use crate::strategy::Bar;
    use crate::vote::{Decision, RestReason};

    #[test]
    fn plan_message_shows_budget_in_market_currency() {
        let decision = Decision::Trade { regime: Regime::Sideways, share: 1.0, voters: vec!["a".into()] };
        let instrument = Some(Instrument { code: "QQQ".into(), name: String::new(), strategy: StrategyKind::RangeRevert { band_pct: 0.3 } });
        let plan = |budget_krw| DayPlan { date: NaiveDate::from_ymd_opt(2026, 12, 10).unwrap(), decision: decision.clone(), instrument: instrument.clone(), budget_krw, fractional: false };
        assert!(plan_message(Market::Us, "오늘 계획", &plan(75)).ends_with("투입금 $75.00"));
        assert!(plan_message(Market::Kr, "오늘 계획", &plan(500_000)).ends_with("투입금 500,000원"));
        let weak = DayPlan { decision: Decision::Rest { reason: RestReason::WeakEvidence { weak: 2, total: 2 } }, instrument: None, ..plan(75) };
        assert_eq!(plan_message(Market::Us, "오늘 계획", &weak), "오늘은 쉽니다: 근거 약함 2/2");
    }

    #[test]
    fn premarket_slack_includes_evidence_from_a_winning_voter() {
        let day = Day::new();
        let path = day.dir.path().join(format!("judgments/{}/a.json", date()));
        let mut j = judgment(date(), "a", Regime::Up);
        j.reasons = vec!["컨텍스트 파일 없음".into(), "반대 근거: 개장 직후 차익 실현".into(), "주요 근거: 선물 상승".into()];
        j.events_today = vec!["10:00 경제지표".into()];
        j.sources = vec!["https://example.org/market?a=1&b=2".into()];
        write_json_atomic(&path, &j).unwrap();
        let dissent_path = path.with_file_name("0.json");
        let mut dissent = judgment(date(), "0", Regime::Down);
        dissent.reasons = vec!["주요 근거: 선물 하락".into()];
        write_json_atomic(&dissent_path, &dissent).unwrap();
        day.run();
        let messages = day.slack.lock().unwrap();
        let plans: Vec<_> = messages.iter().filter(|m| m.starts_with("오늘 계획:")).collect();
        assert_eq!(plans.len(), 1);
        let plan = plans[0];
        for expected in ["판단 근거 · a", "주요 근거: 선물 상승", "반대 근거: 개장 직후 차익 실현", "이벤트: 10:00 경제지표", "출처: https://example.org/market?a=1&amp;b=2"] {
            assert!(plan.contains(expected), "missing {expected} in {plan}");
        }
        assert!(day.notes.lock().unwrap().iter().any(|m| m.starts_with("오늘 계획:") && !m.contains("주요 근거")));
    }

    #[test]
    fn premarket_slack_keeps_plan_when_judgments_are_missing() {
        let day = Day::new();
        std::fs::remove_dir_all(day.dir.path().join("judgments")).unwrap();
        day.run();
        let messages = day.slack.lock().unwrap();
        assert_eq!(messages.iter().filter(|m| m.starts_with("오늘은 쉽니다:")).collect::<Vec<_>>(), vec!["오늘은 쉽니다: 판단 없음"]);
    }

    #[test]
    fn awaiting_midday_only_before_midday_plan_on_eligible_invalidated_days() {
        let inv = Some(ExitReason::Invalidated);
        assert!(awaiting_midday(inv, true, false, t(10, 0), t(12, 50)));
        assert!(!awaiting_midday(inv, true, false, t(12, 50), t(12, 50)), "정오 재판단 시각이 지나면 대기가 아니다");
        assert!(!awaiting_midday(inv, true, true, t(11, 0), t(12, 50)), "이미 정오 결과가 있으면 대기가 아니다");
        assert!(!awaiting_midday(inv, false, false, t(10, 0), t(12, 50)), "정오 재판단 대상이 아니면 그대로 종료");
        assert!(!awaiting_midday(Some(ExitReason::UserStop), true, false, t(10, 0), t(12, 50)));
    }

    #[test]
    fn balance_request_reuses_the_result_until_cache_expires() {
        let dir = tempfile::tempdir().unwrap();
        let view = Mutex::new(RuntimeView::default());
        let broker = FakeBroker::new(vec![], vec![], 10_000.0);
        broker.fail_next_positions.store(1, std::sync::atomic::Ordering::SeqCst);
        tauri::async_runtime::block_on(async {
            for _ in 0..2 {
                let (send, recv) = oneshot::channel();
                reply_balance(&broker, &view, dir.path(), Some(send)).await;
                assert!(recv.await.unwrap().is_err());
            }
            view.lock().unwrap().balance.as_mut().unwrap().0 =
                Instant::now().checked_sub(Duration::from_secs(31)).unwrap();
            let (send, recv) = oneshot::channel();
            reply_balance(&broker, &view, dir.path(), Some(send)).await;
            assert_eq!(recv.await.unwrap().unwrap().cash_krw, 10_000.0);
        });
    }

    fn t(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    /// 미장 하루(09:10 계획 + 09:30~16:00 매분)를 가짜 브로커로 돌린다. 종목 분봉은 09:00부터 80달러.
    fn run_us_day(budget_usd: u64, regime: Regime, midday: Option<Regime>, sell_failures: u32) -> (tempfile::TempDir, FakeBroker, Vec<(Option<NaiveTime>, String)>) {
        run_us_day_graded(Some(3), budget_usd, regime, midday, sell_failures)
    }

    /// 판단 파일의 근거 등급을 정해 미장 하루를 돌린다(미장은 근거 약함 쉼이 기본으로 켜져 있다).
    fn run_us_day_graded(grade: Option<u8>, budget_usd: u64, regime: Regime, midday: Option<Regime>, sell_failures: u32) -> (tempfile::TempDir, FakeBroker, Vec<(Option<NaiveTime>, String)>) {
        run_us_day_graded_mode(TradingMode::Live, grade, budget_usd, regime, midday, sell_failures)
    }

    fn run_us_day_graded_mode(mode: TradingMode, grade: Option<u8>, budget_usd: u64, regime: Regime, midday: Option<Regime>, sell_failures: u32) -> (tempfile::TempDir, FakeBroker, Vec<(Option<NaiveTime>, String)>) {
        run_us_day_seeded(mode, grade, budget_usd, regime, midday, sell_failures, |_| {})
    }

    /// `seed`로 엔진 폴더(일지·상태)를 미리 채운 뒤 미장 하루를 돌린다.
    fn run_us_day_seeded(mode: TradingMode, grade: Option<u8>, budget_usd: u64, regime: Regime, midday: Option<Regime>, sell_failures: u32, seed: impl FnOnce(&Path)) -> (tempfile::TempDir, FakeBroker, Vec<(Option<NaiveTime>, String)>) {
        let dir = tempfile::tempdir().unwrap();
        seed(dir.path());
        let judgment = |m, regime| Judgment { evidence_grade: grade, ..judgment(date(), m, regime) };
        for m in ["a", "b"] {
            write_json_atomic(&dir.path().join(format!("judgments/{}/{m}.json", date())), &judgment(m, regime)).unwrap();
            if let Some(vote) = midday {
                write_json_atomic(&dir.path().join(format!("judgments/{}/midday/{m}.json", date())), &judgment(m, vote)).unwrap();
            }
        }
        let bars = |close: f64| (9 * 60..=16 * 60).map(|m| Bar { time: t(m / 60, m % 60), open: close, high: close, low: close, close, volume: 1 }).collect::<Vec<_>>();
        let mut instrument_bars = bars(80.0);
        if regime == Regime::Sideways {
            instrument_bars[0].open = 81.0;
        }
        if midday == Some(Regime::Sideways) {
            for bar in instrument_bars.iter_mut().filter(|b| b.time > t(11, 30)) { bar.open = 81.0; }
        }
        let broker = FakeBroker::new(instrument_bars, bars(500.0), 100_000.0);
        broker.fail_next_sells.store(sell_failures, std::sync::atomic::Ordering::SeqCst);
        let mut settings = Settings::default();
        settings.us.engines.get_mut(mode).daily_budget_krw = budget_usd;
        settings.mode = mode;
        if mode == TradingMode::Live { settings.us.monthly_base_usd = 1_000.0; }
        let settings = settings.for_engine(Market::Us, mode);
        let mut ticks = vec![t(9, 10)];
        ticks.extend((9 * 60 + 30..=16 * 60).map(|m| t(m / 60, m % 60)));
        let ticks = ticks.into_iter().inspect(|n| *broker.now.lock().unwrap() = Some(*n));
        let (_tx, mut rx) = mpsc::unbounded_channel();
        let view = Mutex::new(RuntimeView::default());
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let messages = Mutex::new(vec![]);
        let notify = |msg: &str| messages.lock().unwrap().push((*broker.now.lock().unwrap(), msg.to_owned()));
        rt.block_on(run_day(&broker, &settings, dir.path(), dir.path(), date(), ticks, false, &mut rx, &view, &notify, &|msg, _| notify(msg), &|_: &str| {}, &|_| true)).unwrap();
        (dir, broker, messages.into_inner().unwrap())
    }

    /// 비트코인(업비트) 하루를 가짜 브로커로 돌린다. 08:50 계획 + 09:00~15:30 매분, KRW-BTC는 1억 원으로 평탄하다.
    fn run_btc_day(regime: Regime, midday: Option<Regime>) -> (tempfile::TempDir, FakeBroker, Vec<(Option<NaiveTime>, String)>) {
        run_btc_day_after(regime, midday, None)
    }

    fn run_btc_day_after(regime: Regime, midday: Option<Regime>, history: Option<u64>) -> (tempfile::TempDir, FakeBroker, Vec<(Option<NaiveTime>, String)>) {
        run_btc_day_with(regime, midday, history, 10_000_000.0)
    }

    /// `history`가 있으면 전날 KRW-BTC 분봉(분당 그 거래대금)을 남겨 두고 돌린다. 오늘 분봉 거래대금은 분당 1이다.
    fn run_btc_day_with(regime: Regime, midday: Option<Regime>, history: Option<u64>, monthly_base: f64) -> (tempfile::TempDir, FakeBroker, Vec<(Option<NaiveTime>, String)>) {
        run_btc_engine_day(regime, midday, history, monthly_base, TradingMode::Live)
    }

    fn run_btc_engine_day(regime: Regime, midday: Option<Regime>, history: Option<u64>, monthly_base: f64, mode: TradingMode) -> (tempfile::TempDir, FakeBroker, Vec<(Option<NaiveTime>, String)>) {
        let dir = tempfile::tempdir().unwrap();
        if let Some(v) = history {
            let day = (9 * 60..=15 * 60 + 30).map(|m| (t(m / 60, m % 60), Bar { time: t(m / 60, m % 60), open: 1e8, high: 1e8, low: 1e8, close: 1e8, volume: v })).collect();
            save_bars(&dir.path().join(format!("bars/{}", date().pred_opt().unwrap())), "index", &day).unwrap();
        }
        write_json_atomic(&dir.path().join(format!("judgments/{}/sol.json", date())), &judgment(date(), "sol", regime)).unwrap();
        if let Some(vote) = midday {
            write_json_atomic(&dir.path().join(format!("judgments/{}/midday/sol.json", date())), &judgment(date(), "sol", vote)).unwrap();
        }
        let bars = (9 * 60..=15 * 60 + 30).map(|m| Bar { time: t(m / 60, m % 60), open: 1e8, high: 1e8, low: 1e8, close: 1e8, volume: 1 }).collect::<Vec<_>>();
        let mut broker = FakeBroker::new(bars.clone(), bars, 10_000_000.0);
        broker.amount_units = 1.0;
        let mut settings = Settings::default();
        settings.btc.engines.get_mut(mode).daily_budget_krw = 1_000_000;
        settings.btc.monthly_base = monthly_base;
        settings.mode = mode;
        let settings = settings.for_engine(Market::Btc, mode);
        let mut ticks = vec![t(8, 50)];
        ticks.extend((9 * 60..=15 * 60 + 30).map(|m| t(m / 60, m % 60)));
        let ticks = ticks.into_iter().inspect(|n| *broker.now.lock().unwrap() = Some(*n));
        let (_tx, mut rx) = mpsc::unbounded_channel();
        let view = Mutex::new(RuntimeView::default());
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let messages = Mutex::new(vec![]);
        let notify = |msg: &str| messages.lock().unwrap().push((*broker.now.lock().unwrap(), msg.to_owned()));
        rt.block_on(run_day(&broker, &settings, dir.path(), dir.path(), date(), ticks, false, &mut rx, &view, &notify, &|msg, _| notify(msg), &|_: &str| {}, &|_| true)).unwrap();
        (dir, broker, messages.into_inner().unwrap())
    }

    fn fill_rows(broker: &FakeBroker) -> Vec<(Side, Quantity, NaiveTime)> {
        broker.fills.lock().unwrap().iter().map(|f| (f.side, f.qty, f.time)).collect()
    }

    #[test]
    fn btc_up_day_buys_by_amount_and_sells_fractional_at_force_close() {
        let (dir, broker, _) = run_btc_day(Regime::Up, None);
        let q: Quantity = "0.01".parse().unwrap();
        assert_eq!(fill_rows(&broker), [(Side::Buy, q, t(9, 6)), (Side::Sell, q, t(15, 15))], "100만 원 금액 매수, 15:15 전량 정리");
        assert!(broker.calls.lock().unwrap().iter().any(|c| c == "fractional_sell:KRW-BTC"));
        let events = std::fs::read_to_string(dir.path().join("events.jsonl")).unwrap();
        assert_eq!(events.matches("체결가 차이 +0.00%").count(), 2, "매수·매도마다 주문 직전 가격 대비 차이를 남긴다");
    }

    #[test]
    fn btc_down_day_rests_and_midday_up_trades_afternoon() {
        let (dir, broker, _) = run_btc_day(Regime::Down, None);
        assert!(broker.fills.lock().unwrap().is_empty());
        let r: DayRecord = read_json(&dir.path().join(format!("journal/{}.json", date()))).unwrap().unwrap();
        assert_eq!(r.plan.decision, Decision::Rest { reason: RestReason::RegimeRest { regime: Regime::Down } });
        assert_eq!(r.plan.decision.prediction(), Some(Regime::Down), "쉬어도 판단은 채점한다");

        let (_, broker, _) = run_btc_day(Regime::Down, Some(Regime::Up));
        let q: Quantity = "0.01".parse().unwrap();
        assert_eq!(fill_rows(&broker), [(Side::Buy, q, t(12, 52)), (Side::Sell, q, t(15, 15))], "재계획 뒤 첫 완성 봉(12:51)을 넣는 12:52에 산다");
    }

    #[test]
    fn btc_rests_without_monthly_base_and_halts_on_monthly_loss() {
        let (dir, broker, messages) = run_btc_day_with(Regime::Up, None, None, 0.0);
        assert!(broker.fills.lock().unwrap().is_empty());
        let r: DayRecord = read_json(&dir.path().join(format!("journal/{}.json", date()))).unwrap().unwrap();
        assert_eq!(r.plan.decision, Decision::Rest { reason: RestReason::DataError }, "기준 금액이 없으면 쉰다");
        assert!(messages.iter().any(|(_, m)| m.contains("비트코인 월 손실 기준 금액")), "{messages:?}");
        let month = format!("{:04}-{:02}", date().year(), date().month());
        assert!(monthly_halt(1_000_000.0, us_month_value("비트코인", 1_000_000.0, &[(date(), -90_000.0)], &month).unwrap(), &Settings::default().btc.engines.live.risk), "기준 + 이번 달 손익으로 8% 넘게 줄면 정지");
    }

    #[test]
    fn btc_paper_judges_monthly_loss_on_virtual_account_without_live_base() {
        let (_, broker, _) = run_btc_engine_day(Regime::Up, None, None, 0.0, TradingMode::Paper);
        assert_eq!(broker.fills.lock().unwrap().len(), 2, "실전 월 기준 금액이 없어도 모의는 가상 계좌 평가액으로 거래한다");
    }

    #[test]
    fn btc_low_volume_holds_entry_and_records_it() {
        let (dir, broker, _) = run_btc_day_after(Regime::Up, None, Some(1_000));
        assert!(broker.fills.lock().unwrap().is_empty(), "전날보다 거래대금이 적으면 사지 않는다");
        let events = std::fs::read_to_string(dir.path().join("events.jsonl")).unwrap();
        assert!(events.contains("거래량 부족"), "{events}");
        let (_, broker, _) = run_btc_day_after(Regime::Up, None, Some(1));
        assert_eq!(broker.fills.lock().unwrap().len(), 2, "같은 수준이면 진입한다");
    }

    /// 비트코인 ETF 하루(09:10 계획 + 09:30~16:00 매분). BITX 20달러, 정규장 종료 조회 결과를 정한다.
    fn run_btc_us_day(regime: Regime, regular_end: Result<Option<NaiveTime>, String>) -> (tempfile::TempDir, FakeBroker, Vec<(Option<NaiveTime>, String)>) {
        run_btc_us_day_with(regime, regular_end, 1_000)
    }

    fn run_btc_us_day_with(regime: Regime, regular_end: Result<Option<NaiveTime>, String>, budget_usd: u64) -> (tempfile::TempDir, FakeBroker, Vec<(Option<NaiveTime>, String)>) {
        run_btc_us_day_with_mode(TradingMode::Live, regime, regular_end, budget_usd)
    }

    fn run_btc_us_day_with_mode(mode: TradingMode, regime: Regime, regular_end: Result<Option<NaiveTime>, String>, budget_usd: u64) -> (tempfile::TempDir, FakeBroker, Vec<(Option<NaiveTime>, String)>) {
        let dir = tempfile::tempdir().unwrap();
        write_json_atomic(&dir.path().join(format!("judgments/{}/sol.json", date())), &judgment(date(), "sol", regime)).unwrap();
        let bars = |close: f64| (9 * 60..=16 * 60).map(|m| Bar { time: t(m / 60, m % 60), open: close, high: close, low: close, close, volume: 1 }).collect::<Vec<_>>();
        let mut broker = FakeBroker::new(bars(20.0), bars(1e8), 10_000.0);
        broker.regular_end = regular_end;
        let mut settings = Settings::default();
        settings.btc_us.engines.get_mut(mode).daily_budget_krw = budget_usd;
        if mode == TradingMode::Live { settings.btc_us.monthly_base = 10_000.0; }
        settings.mode = mode;
        let settings = settings.for_engine(Market::BtcUs, mode);
        let mut ticks = vec![t(9, 10)];
        ticks.extend((9 * 60 + 30..=16 * 60).map(|m| t(m / 60, m % 60)));
        let ticks = ticks.into_iter().inspect(|n| *broker.now.lock().unwrap() = Some(*n));
        let (_tx, mut rx) = mpsc::unbounded_channel();
        let view = Mutex::new(RuntimeView::default());
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let messages = Mutex::new(vec![]);
        let notify = |msg: &str| messages.lock().unwrap().push((*broker.now.lock().unwrap(), msg.to_owned()));
        rt.block_on(run_day(&broker, &settings, dir.path(), dir.path(), date(), ticks, false, &mut rx, &view, &notify, &|msg, _| notify(msg), &|_: &str| {}, &|_| true)).unwrap();
        (dir, broker, messages.into_inner().unwrap())
    }

    #[test]
    fn us_paper_uses_virtual_equity_and_fractional_close() {
        for ((dir, broker, _), code, equity) in [
            (run_us_day_graded_mode(TradingMode::Paper, Some(3), 1_000, Regime::Up, None, 0), "TQQQ", 100_000.0),
            (run_btc_us_day_with_mode(TradingMode::Paper, Regime::Up, Ok(None), 10), "BITX", 10_000.0),
        ] {
            let fills = broker.fills.lock().unwrap();
            assert_eq!(fills.len(), 2);
            assert_eq!(fills[0].code, code);
            if code == "BITX" {
                assert_eq!(fills[1].time, t(14, 50));
                assert!(fills[0].qty.is_fractional());
            }
            assert_eq!(config::load_state(dir.path()).unwrap().monthly_baseline.unwrap().value_krw, equity);
        }
    }

    #[test]
    fn btc_etf_closes_fifteen_minutes_before_early_close() {
        let (_, broker, _) = run_btc_us_day(Regime::Up, Ok(None));
        let codes = |b: &FakeBroker| b.fills.lock().unwrap().iter().map(|f| (f.side, f.code.clone(), f.time)).collect::<Vec<_>>();
        assert_eq!(codes(&broker), [(Side::Buy, "BITX".to_string(), t(9, 36)), (Side::Sell, "BITX".to_string(), t(15, 45))]);
        let (_, broker, messages) = run_btc_us_day(Regime::Down, Ok(Some(t(13, 0))));
        assert_eq!(codes(&broker), [(Side::Buy, "SBIT".to_string(), t(9, 36)), (Side::Sell, "SBIT".to_string(), t(12, 45))], "13:00 조기 마감이면 12:45 정리");
        assert!(messages.iter().any(|(_, m)| m.contains("조기 마감")), "{messages:?}");
    }

    #[test]
    fn btc_etf_buys_fraction_only_when_one_share_costs_more_than_budget() {
        let (dir, broker, _) = run_btc_us_day_with(Regime::Up, Ok(None), 10);
        let fills = broker.fills.lock().unwrap().clone();
        assert_eq!(fills.iter().map(|f| (f.side, f.qty.to_string(), f.time)).collect::<Vec<_>>(),
            [(Side::Buy, "0.4975".to_string(), t(9, 36)), (Side::Sell, "0.4975".to_string(), t(14, 50))], "20달러 BITX를 10달러로 소수점 매수, 소수점 정리 시각에 매도");
        let r: DayRecord = read_json(&dir.path().join(format!("journal/{}.json", date()))).unwrap().unwrap();
        assert!(r.plan.fractional, "일지에 소수점 계획을 남긴다");
        let (_, broker, _) = run_btc_us_day_with(Regime::Up, Ok(None), 50);
        assert_eq!(broker.fills.lock().unwrap()[0].qty, Quantity::from(2), "1주를 살 수 있으면 정수 주만 산다");
    }

    #[test]
    fn btc_etf_without_close_time_takes_no_new_entry() {
        let (_, broker, messages) = run_btc_us_day(Regime::Up, Err("calendar timeout".into()));
        assert!(broker.fills.lock().unwrap().is_empty());
        assert!(messages.iter().any(|(_, m)| m.contains("정규장 종료 시각")), "{messages:?}");
        let (_, broker, _) = run_btc_us_day(Regime::Sideways, Ok(None));
        assert!(broker.fills.lock().unwrap().is_empty(), "횡보 판단이면 쉰다");
    }

    #[test]
    fn btc_midday_rest_regime_closes_morning_holding() {
        let (_, broker, _) = run_btc_day(Regime::Up, Some(Regime::Down));
        let q: Quantity = "0.01".parse().unwrap();
        assert_eq!(fill_rows(&broker), [(Side::Buy, q, t(9, 6)), (Side::Sell, q, t(12, 50))], "정오 하락 판단이면 보유분을 판다");
    }

    #[test]
    fn volume_gate_compares_same_window_median() {
        let gate = config::VolumeGate { lookback_days: 20, window_min: 60, min_ratio: 0.7 };
        let day = |v: u64| (0..180).map(|m| (t(9 + m / 60, m % 60), Bar { time: t(9 + m / 60, m % 60), open: 1.0, high: 1.0, low: 1.0, close: 1.0, volume: v })).collect::<BTreeMap<_, _>>();
        let afternoon_only: BTreeMap<_, _> = day(1000).into_iter().filter(|(t0, _)| *t0 >= t(11, 0)).collect();
        let past = [day(10), day(20), day(30), afternoon_only];
        // 11:00 기준 10:00~10:59 합: 600·1200·1800 → 중앙값 1200, 기준 840. 그 구간 봉이 없는 날은 뺀다.
        assert_eq!(volume_ok(&day(14), &past, t(11, 0), &gate), Some(true), "840 = 기준");
        assert_eq!(volume_ok(&day(13), &past, t(11, 0), &gate), Some(false), "780 < 840");
        assert_eq!(volume_ok(&day(13), &[], t(11, 0), &gate), None, "비교할 기록 없음");
        let wide = config::VolumeGate { window_min: 600, ..gate };
        assert!(volume_ok(&day(13), &past, t(9, 31), &wide).is_some(), "자정을 넘는 구간은 0시부터 센다(패닉하지 않는다)");
    }

    #[test]
    fn volume_history_reads_recent_recorded_days_before_today() {
        let dir = tempfile::tempdir().unwrap();
        let one = |v: u64| BTreeMap::from([(t(9, 0), Bar { time: t(9, 0), open: 1.0, high: 1.0, low: 1.0, close: 1.0, volume: v })]);
        for (day, v) in [(1, 1), (3, 3), (4, 4), (11, 99)] {
            save_bars(&dir.path().join(format!("bars/2026-12-{day:02}")), "KRW-BTC", &one(v)).unwrap();
        }
        let h = volume_history(dir.path(), NaiveDate::from_ymd_opt(2026, 12, 11).unwrap(), "KRW-BTC", 2);
        assert_eq!(h.iter().map(|d| d[&t(9, 0)].volume).collect::<Vec<_>>(), [4, 3], "오늘은 빼고 최근 기록일부터");
    }

    #[test]
    fn us_day_trades_on_new_york_times() {
        let (dir, broker, _) = run_us_day(1_000, Regime::Up, None, 0);
        let fills: Vec<_> = broker.fills.lock().unwrap().iter().map(|f| (f.side, f.code.clone(), f.qty, f.time)).collect();
        assert_eq!(fills, [(Side::Buy, "TQQQ".to_string(), 12.into(), t(9, 36)), (Side::Sell, "TQQQ".to_string(), 12.into(), t(15, 45))], "진입 09:36(09:35 봉 완성 후), 전량 정리 15:45");
        assert!(dir.path().join(format!("bars/{}/index.json", date())).exists());
    }

    #[test]
    fn us_day_rests_on_weak_evidence_by_default() {
        let (dir, broker, _) = run_us_day_graded(None, 1_000, Regime::Up, None, 0);
        assert!(broker.fills.lock().unwrap().is_empty());
        let r: DayRecord = read_json(&dir.path().join(format!("journal/{}.json", date()))).unwrap().unwrap();
        assert_eq!(r.plan.decision, Decision::Rest { reason: RestReason::WeakEvidence { weak: 2, total: 2 } });
    }

    #[test]
    fn us_day_rests_when_budget_buys_no_share() {
        let (dir, broker, _) = run_us_day(50, Regime::Up, None, 0);
        assert!(broker.fills.lock().unwrap().is_empty());
        let r: DayRecord = read_json(&dir.path().join(format!("journal/{}.json", date()))).unwrap().unwrap();
        assert_eq!(r.plan.decision, Decision::Rest { reason: RestReason::BudgetBelowOneShare });
    }

    /// 전날 손익을 쌓은 투입금으로 계획한다. 설정 투입금 $50으로는 $80짜리 1주를 못 사지만 +$40이 쌓이면 산다.
    fn run_us_day_after_pnl(base_budget: u64) -> (tempfile::TempDir, FakeBroker, Vec<(Option<NaiveTime>, String)>) {
        let yesterday = date().pred_opt().unwrap();
        run_us_day_seeded(TradingMode::Live, Some(3), 50, Regime::Up, None, 0, |dir| {
            let prior = DayRecord { realized_pnl_krw: 40.0, mode: TradingMode::Live, ..crate::journal::tests::record(yesterday, None, vec![]) };
            journal::save_day(dir, &prior).unwrap();
            let base = config::BudgetBase { budget: base_budget, since: yesterday };
            config::save_state(dir, &config::RuntimeState { budget_base: Some(base), ..Default::default() }).unwrap();
        })
    }

    #[test]
    fn engine_plans_with_budget_including_pnl_since_budget_was_set() {
        let (dir, broker, messages) = run_us_day_after_pnl(50);
        let r: DayRecord = read_json(&dir.path().join(format!("journal/{}.json", date()))).unwrap().unwrap();
        assert_eq!(r.plan.budget_krw, 90);
        assert!(messages.iter().any(|(_, m)| m.starts_with("오늘 계획") && m.contains("$90")), "{messages:?}");
        assert_eq!(broker.fills.lock().unwrap().first().map(|f| (f.side, f.qty)), Some((Side::Buy, 1.into())));
    }

    #[test]
    fn engine_restarts_budget_base_when_budget_setting_changed() {
        let (dir, broker, _) = run_us_day_after_pnl(30);
        let r: DayRecord = read_json(&dir.path().join(format!("journal/{}.json", date()))).unwrap().unwrap();
        assert_eq!(r.plan.decision, Decision::Rest { reason: RestReason::BudgetBelowOneShare });
        assert!(broker.fills.lock().unwrap().is_empty());
        assert_eq!(config::load_state(dir.path()).unwrap().budget_base, Some(config::BudgetBase { budget: 50, since: date() }));
    }

    #[test]
    fn fractional_sideways_day_buys_below_one_share_and_closes_early() {
        let (dir, broker, _) = run_us_day(50, Regime::Sideways, None, 0);
        let r: DayRecord = read_json(&dir.path().join(format!("journal/{}.json", date()))).unwrap().unwrap();
        assert!(matches!(r.plan.decision, Decision::Trade { regime: Regime::Sideways, .. }), "{:?}", r.plan.decision);
        let fills = broker.fills.lock().unwrap();
        assert_eq!(fills.len(), 2);
        assert_eq!(fills[0].qty.to_string(), "0.621875");
        assert_eq!((fills[1].qty, fills[1].time), (fills[0].qty, t(14, 50)));
    }

    #[test]
    fn fractional_cutoff_notifies_and_ends_sell_retries() {
        let (_, broker, messages) = run_us_day(50, Regime::Sideways, None, 100);
        assert_eq!(broker.fills.lock().unwrap().len(), 1);
        assert_eq!(broker.calls.lock().unwrap().iter().filter(|c| c.starts_with("fractional_sell:")).count(), 10);
        assert!(messages.iter().any(|(at, msg)| *at == Some(t(15, 0)) && msg.contains("이월")));
    }

    #[test]
    fn midday_fractional_mode_follows_new_plan() {
        for (morning, afternoon, close) in [(Regime::Up, Regime::Sideways, t(14, 50)), (Regime::Sideways, Regime::Down, t(15, 45))] {
            let (_, broker, _) = run_us_day(1000, morning, Some(afternoon), 0);
            let fills = broker.fills.lock().unwrap();
            assert_eq!(fills.len(), 4, "{morning:?} -> {afternoon:?}: {fills:?}");
            assert_eq!(fills[2].qty.is_fractional(), afternoon == Regime::Sideways);
            assert_eq!((fills[3].side, fills[3].time, fills[3].qty), (Side::Sell, close, fills[2].qty));
        }
    }

    #[test]
    fn opening_range_ignores_forming_bar_snapshot() {
        let mut day = Day::new();
        day.settings.mapping.up.strategy = StrategyKind::OpeningRangeBreakout { minutes: 15 };
        let real: Vec<Bar> = flat(10_000.0).into_iter().map(|b| if b.time >= t(9, 20) { Bar { open: 10_100.0, high: 10_100.0, low: 10_100.0, close: 10_100.0, ..b } } else { b }).collect();
        let (_tx, mut rx) = mpsc::unbounded_channel();
        // 개장 틱에는 체결 전 09:00 봉이 전일 종가(11,000원)로 보이고 다음 틱부터 실제 값이 된다.
        day.run_on(&mut rx, |n| {
            let mut bars = real.clone();
            if n == t(9, 0) {
                bars[0] = Bar { open: 11_000.0, high: 11_000.0, low: 11_000.0, close: 11_000.0, volume: 0, ..bars[0].clone() };
            }
            *day.broker.bars.lock().unwrap() = bars;
        });
        let buys: Vec<_> = day.broker.fills.lock().unwrap().iter().filter(|f| f.side == Side::Buy).map(|f| f.code.clone()).collect();
        assert_eq!(buys, ["122630"], "완성된 봉으로 잡은 시초 고가 10,000원을 09:20 봉이 돌파한다");
    }

    #[test]
    fn kr_paper_day_saves_all_mapping_bars_and_gap_report() {
        let day = Day::new();
        day.run();
        let bars_dir = day.dir.path().join(format!("bars/{}", date()));
        for name in ["kospi200", "122630", "252670", "069500"] {
            let v: Vec<Bar> = read_json(&bars_dir.join(format!("{name}.json"))).unwrap().unwrap();
            assert!(v.first().unwrap().time == t(9, 0) && v.last().unwrap().time >= t(15, 15), "{name} 개장부터 강제 청산까지 저장");
        }
        let gaps: serde_json::Value = read_json(&bars_dir.join("gaps.json")).unwrap().unwrap();
        assert_eq!(gaps["status"], "검증 가능");

        let gappy = Day::new();
        gappy.broker.index_bars.lock().unwrap().retain(|b| !(t(10, 0)..=t(10, 4)).contains(&b.time));
        gappy.run();
        let gaps: serde_json::Value = read_json(&gappy.dir.path().join(format!("bars/{}/gaps.json", date()))).unwrap().unwrap();
        assert_eq!(gaps["status"], "검증 불가");
        assert_eq!(gaps["missing"]["kospi200"], serde_json::json!([["10:00:00", "10:04:00"]]));
        assert_eq!(gaps["missing"]["252670"], serde_json::json!([]));
    }

    #[test]
    fn kr_paper_saves_comparison_index_and_trades_on_trading_index() {
        let day = Day::new();
        *day.broker.comparison_index.lock().unwrap() = Some(flat(2000.0));
        day.run();
        let v: Vec<Bar> = read_json(&day.dir.path().join(format!("bars/{}/kospi200.json", date()))).unwrap().unwrap();
        assert!(v.len() > 300 && v.iter().all(|b| b.close == 2000.0), "매매용 지수가 아닌 비교용 분봉만 저장");
        assert_eq!(day.fills(), [fill(Side::Buy, "122630", t(9, 6)), fill(Side::Sell, "122630", t(15, 15))], "매매는 그대로");

        let no_source = Day::new();
        *no_source.broker.comparison_index.lock().unwrap() = Some(vec![]);
        no_source.run();
        let gaps: serde_json::Value = read_json(&no_source.dir.path().join(format!("bars/{}/gaps.json", date()))).unwrap().unwrap();
        assert_eq!(gaps["missing"]["kospi200"], serde_json::json!([["09:00:00", "15:15:00"]]), "매매용 지수로 채우지 않는다");
    }

    #[test]
    fn comparison_bars_are_fetched_after_orders() {
        let day = Day::new();
        day.run();
        let calls = day.broker.calls.lock().unwrap().clone();
        let buy = calls.iter().position(|c| c == "buy:122630").unwrap();
        assert_eq!(calls[buy + 1], "bars:069500", "주문을 낸 뒤 비교용 종목을 조회한다");
    }

    #[test]
    fn kr_live_day_also_collects() {
        let mut day = Day::new();
        day.settings.mode = TradingMode::Live;
        day.run();
        let bars_dir = day.dir.path().join(format!("bars/{}", date()));
        for name in ["kospi200", "122630", "252670", "069500", "gaps"] {
            assert!(bars_dir.join(format!("{name}.json")).exists(), "{name}");
        }
    }

    #[test]
    fn kr_close_persists_comparison_and_collects_fixed_etfs_with_custom_mapping() {
        let mut day = Day::new();
        day.settings.mapping.up.code = "123456".into();
        day.settings.mapping.sideways.code = "234567".into();
        let path = day.dir.path().join(format!("comparison/{}.json", date()));
        let (_tx, mut rx) = mpsc::unbounded_channel();
        day.run_on(&mut rx, |_| assert!(!path.exists(), "장중에는 비교 원장에 쓰지 않는다"));
        assert!(path.exists(), "마감 후 비교 원장에 쓴다");
        for code in ["122630", "069500"] {
            assert!(day.bars_dir().join(format!("{code}.json")).exists(), "{code}");
        }
    }

    #[test]
    fn collection_is_saved_during_the_session() {
        let day = Day::new();
        let saved_by_0930 = Mutex::new(None);
        let (_tx, mut rx) = mpsc::unbounded_channel();
        day.run_on(&mut rx, |n| {
            if n == t(9, 30) {
                let v: Option<Vec<Bar>> = read_json(&day.bars_dir().join("252670.json")).unwrap();
                *saved_by_0930.lock().unwrap() = v.and_then(|v| v.last().map(|b| b.time));
            }
        });
        let last = saved_by_0930.into_inner().unwrap();
        assert!(last.is_some_and(|l| l >= t(9, 25)), "5분 간격으로 장중 저장: {last:?}");
    }

    #[test]
    fn collection_save_failure_is_logged_and_trading_continues() {
        let day = Day::new();
        std::fs::create_dir_all(day.dir.path().join("bars")).unwrap();
        std::fs::write(day.bars_dir(), "폴더 자리를 파일이 막는다").unwrap();
        day.run();
        assert_eq!(day.fills(), [fill(Side::Buy, "122630", t(9, 6)), fill(Side::Sell, "122630", t(15, 15))], "매매는 그대로");
        let events = std::fs::read_to_string(day.dir.path().join("events.jsonl")).unwrap();
        assert!(events.contains("분봉 중간 저장 실패"), "시스템 로그에 남긴다");
    }

    #[test]
    fn restart_backfills_to_open_and_keeps_saved_bars() {
        let mut day = Day::new();
        day.broker.window = Some(30);
        day.settings.backfill_pages_per_tick = 1;
        day.saved_until_1030();
        day.run_from(t(12, 0));
        for name in ["kospi200", "122630", "252670", "069500"] {
            assert_eq!(day.missing(name), [], "{name} 09:00~15:15 빠짐없이");
        }
        let gaps: serde_json::Value = read_json(&day.bars_dir().join("gaps.json")).unwrap().unwrap();
        assert_eq!(gaps["status"], "검증 가능");
        let calls = day.calls();
        let most_pages = calls.split(|c| c == "tick").map(|tick| tick.iter().filter(|c| c.starts_with("page:")).count()).max().unwrap();
        assert_eq!(most_pages, 1, "틱마다 설정한 횟수까지만 채운다");
    }

    #[test]
    fn backfill_runs_after_orders_in_the_same_tick() {
        let mut day = Day::new();
        day.broker.window = Some(30);
        day.broker.positions.lock().unwrap().push(Position { code: "122630".into(), name: String::new(), qty: 10.into(), avg_price: 10_000.0, current_price: 10_000.0, eval_krw: 100_000.0 });
        day.saved_until_1030();
        day.run_from(t(12, 0));
        let calls = day.calls();
        let tick = calls.split(|c| c == "tick").find(|tick| tick.iter().any(|c| c.starts_with("sell:"))).unwrap();
        let sell = tick.iter().position(|c| c.starts_with("sell:")).unwrap();
        let first_page = tick.iter().position(|c| c.starts_with("page:")).expect("같은 틱에 채우기 조회");
        assert!(sell < first_page, "주문을 낸 뒤 채운다: {tick:?}");
    }

    #[test]
    fn unfillable_minutes_stay_in_gaps_without_endless_requests() {
        let mut day = Day::new();
        day.broker.window = Some(30);
        day.broker.bars.lock().unwrap().retain(|b| !(t(10, 40)..=t(10, 41)).contains(&b.time));
        day.saved_until_1030();
        day.run_from(t(12, 0));
        let gaps: serde_json::Value = read_json(&day.bars_dir().join("gaps.json")).unwrap().unwrap();
        assert_eq!(gaps["status"], "검증 불가");
        assert_eq!(gaps["missing"]["252670"], serde_json::json!([["10:40:00", "10:41:00"]]));
        let pages = day.calls().iter().filter(|c| c.starts_with("page:")).count();
        assert!(pages <= 12, "채울 수 없는 구간을 매 틱 다시 묻지 않는다: {pages}회");
    }

    #[test]
    fn save_bars_merges_with_earlier_file() {
        let dir = tempfile::tempdir().unwrap();
        let bar = |m: u32| (t(9, m), Bar { time: t(9, m), open: 1.0, high: 1.0, low: 1.0, close: m as f64, volume: 1 });
        save_bars(dir.path(), "x", &BTreeMap::from([bar(0), bar(1)])).unwrap();
        let mut later = BTreeMap::from([bar(2)]);
        later.insert(t(9, 1), Bar { close: 9.0, ..bar(1).1 });
        save_bars(dir.path(), "x", &later).unwrap();
        let v: Vec<Bar> = read_json(&dir.path().join("x.json")).unwrap().unwrap();
        assert_eq!(v.iter().map(|b| b.close).collect::<Vec<_>>(), [0.0, 9.0, 2.0], "재시작 전 봉을 지우지 않고 새 값이 이긴다");
    }

    #[test]
    fn startup_mode_cases() {
        let s = Settings::default();
        let times = DayTimes::from(&s.times).unwrap();
        let plan = t(8, 50);
        assert_eq!(startup_mode(t(8, 0), false, &times, plan), StartupMode::Normal);
        assert_eq!(startup_mode(t(11, 0), false, &times, plan), StartupMode::ExitOnly);
        assert_eq!(startup_mode(t(16, 0), true, &times, plan), StartupMode::ExitOnly);
        assert_eq!(startup_mode(t(16, 0), false, &times, plan), StartupMode::Idle);
    }

    const DATE: (i32, u32, u32) = (2026, 12, 1);

    fn date() -> NaiveDate {
        NaiveDate::from_ymd_opt(DATE.0, DATE.1, DATE.2).unwrap()
    }

    /// 08:50 계획 틱 + 09:00~15:30 매분
    fn day_ticks() -> Vec<NaiveTime> {
        let mut v = vec![t(8, 50)];
        v.extend((9 * 60..=15 * 60 + 30).map(|m| t(m / 60, m % 60)));
        v
    }

    fn flat(close: f64) -> Vec<Bar> {
        (9 * 60..=15 * 60 + 30)
            .map(|m| Bar { time: t(m / 60, m % 60), open: close, high: close, low: close, close, volume: 1 })
            .collect()
    }

    struct Day {
        dir: tempfile::TempDir,
        broker: FakeBroker,
        settings: Settings,
        notes: Mutex<Vec<String>>,
        slack: Mutex<Vec<String>>,
        view: Mutex<RuntimeView>,
        /// 컨텍스트를 쓰는 기준 엔진인지
        base: bool,
        date: NaiveDate,
    }

    impl Day {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            for m in ["a", "b"] {
                let p = dir.path().join(format!("judgments/{}/{m}.json", date()));
                write_json_atomic(&p, &judgment(date(), m, Regime::Up)).unwrap();
            }
            let settings = Settings { daily_budget_krw: 1_000_000, ..Settings::default() };
            Day { dir, broker: FakeBroker::new(flat(10_000.0), flat(1000.0), 10_000_000.0), settings, notes: Mutex::new(vec![]), slack: Mutex::new(vec![]), view: Mutex::new(RuntimeView::default()), base: true, date: date() }
        }

        fn run(&self) {
            self.run_with_stop(None)
        }

        /// `stop_at` 틱 직전에 오늘 중지를 누른다.
        fn run_with_stop(&self, stop_at: Option<NaiveTime>) {
            self.run_with(stop_at.map(|t| (t, Request::Stop)));
        }

        /// `at` 틱 직전에 재개를 누르고 런타임의 답을 돌려준다.
        fn run_with_resume(&self, at: NaiveTime) -> Result<String, String> {
            let (tx, mut rx) = oneshot::channel();
            self.run_with(Some((at, Request::Resume(tx))));
            rx.try_recv().expect("runtime replied")
        }

        /// 종료 요청을 마쳐 엔진이 끝나야 하면 true
        fn run_with(&self, req: Option<(NaiveTime, Request)>) -> bool {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let mut req = req;
            self.run_on(&mut rx, |n| {
                if req.as_ref().is_some_and(|(t, _)| *t == n) {
                    tx.send(req.take().unwrap().1).unwrap();
                }
            })
        }

        /// 틱마다 `at_tick`을 부른 뒤 그 틱을 돌린다. 요청은 `rx`로 받는다.
        fn run_on(&self, rx: &mut mpsc::UnboundedReceiver<Request>, mut at_tick: impl FnMut(NaiveTime) + Send) -> bool {
            let view = &self.view;
            let notify = |m: &str| self.notes.lock().unwrap().push(m.to_string());
            let slack = |m: &str| self.slack.lock().unwrap().push(m.to_string());
            let ticks = day_ticks().into_iter().inspect(|n| {
                *self.broker.now.lock().unwrap() = Some(*n);
                at_tick(*n);
            });
            let base = |_| self.base;
            let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
            rt.block_on(run_day(&self.broker, &self.settings, self.dir.path(), self.dir.path(), self.date, ticks, false, rx, view, &notify, &|msg, slack_msg| { notify(msg); slack(slack_msg); }, &slack, &base))
                .unwrap()
        }

        /// 장중 재시작: `start`부터 틱을 돌린다. 틱마다 호출 기록에 "tick"을 남긴다.
        fn run_from(&self, start: NaiveTime) {
            self.run_ticks(day_ticks().into_iter().filter(|n| *n >= start).collect());
        }

        fn run_ticks(&self, ticks: Vec<NaiveTime>) {
            let (_tx, mut rx) = mpsc::unbounded_channel();
            let ticks = ticks.into_iter().inspect(|n| {
                *self.broker.now.lock().unwrap() = Some(*n);
                self.broker.calls.lock().unwrap().push("tick".into());
            });
            let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
            rt.block_on(run_day(&self.broker, &self.settings, self.dir.path(), self.dir.path(), self.date, ticks, false, &mut rx, &self.view, &|_: &str| {}, &|_, _| {}, &|_: &str| {}, &|_| self.base))
                .unwrap();
        }

        fn bars_dir(&self) -> PathBuf {
            self.dir.path().join(format!("bars/{}", self.date))
        }

        /// 앞 실행이 10:30까지 저장해 둔 비교용 분봉
        fn saved_until_1030(&self) {
            for name in ["kospi200", "122630", "252670", "069500"] {
                let bars: Vec<Bar> = flat(10_000.0).into_iter().filter(|b| b.time <= t(10, 30)).collect();
                write_json_atomic(&self.bars_dir().join(format!("{name}.json")), &bars).unwrap();
            }
        }

        fn missing(&self, name: &str) -> Vec<(NaiveTime, NaiveTime)> {
            let bars: Vec<Bar> = read_json(&self.bars_dir().join(format!("{name}.json"))).unwrap().unwrap_or_default();
            missing_ranges(&bars.iter().map(|b| b.time).collect(), t(9, 0), t(15, 15))
        }

        fn calls(&self) -> Vec<String> {
            self.broker.calls.lock().unwrap().clone()
        }

        fn record(&self) -> DayRecord {
            read_json(&self.dir.path().join(format!("journal/{}.json", self.date))).unwrap().unwrap()
        }

        fn context_written(&self) -> bool {
            self.dir.path().join("context/latest.json").exists()
        }

        fn write_judgments(&self, sub: &str, models: &[&str], regime: Regime) {
            for m in models {
                let p = self.dir.path().join(format!("judgments/{}/{sub}{m}.json", self.date));
                write_json_atomic(&p, &judgment(self.date, m, regime)).unwrap();
            }
        }

        fn fills(&self) -> Vec<(Side, String, NaiveTime)> {
            self.broker.fills.lock().unwrap().iter().map(|f| (f.side, f.code.clone(), f.time)).collect()
        }
    }

    fn fill(side: Side, code: &str, time: NaiveTime) -> (Side, String, NaiveTime) {
        (side, code.to_string(), time)
    }

    #[test]
    fn slack_gets_each_fill_and_sell_done_with_journal_pnl() {
        let day = Day::new();
        day.run();
        let fee = 2_000_000.0 * day.settings.fee_rate;
        assert_eq!(day.slack.lock().unwrap()[1..], [
            "매수 체결 · KODEX 레버리지(122630) · 100주 · 10,000원".to_string(),
            "매도 체결 · KODEX 레버리지(122630) · 100주 · 10,000원".to_string(),
            format!("매도 완료 · KODEX 레버리지(122630) · 손익 -{fee}원"),
        ]);
    }

    #[test]
    fn kr_live_limit_order_buys_at_limit_and_sells_at_market() {
        let mut day = Day::new();
        (day.settings.mode, day.settings.kr_live_order) = (TradingMode::Live, config::OrderKind::Limit);
        day.run();
        // 10,000원 × 1.005(레버리지 여유) = 10,050원, 10원 단위
        let calls: Vec<String> = day.calls().into_iter().filter(|c| c.starts_with("limit:") || c.starts_with("buy:") || c.starts_with("sell:")).collect();
        assert_eq!(calls, ["limit:122630@10050", "sell:122630"]);
        let market = Day::new();
        market.run();
        let bars = |d: &Day| d.calls().iter().filter(|c| c.starts_with("bars:")).count();
        assert_eq!(bars(&day), bars(&market), "지정가는 이미 받은 분봉 종가로 정해 시세를 더 조회하지 않는다");
    }

    #[test]
    fn kr_live_limit_qty_uses_latest_rounded_order_price() {
        let mut day = Day::new();
        (day.settings.mode, day.settings.kr_live_order) = (TradingMode::Live, config::OrderKind::Limit);
        // 09:05 종가로는 100주, 09:06 여유 적용가로는 99주, 호가 올림 후에는 98주다.
        day.settings.daily_budget_krw = 1_001_000;
        day.broker.bars.lock().unwrap()[6].close = 10_060.0;
        day.run();
        assert!(day.calls().iter().any(|c| c == "limit:122630@10120"));
        assert_eq!(day.broker.fills.lock().unwrap()[0].qty.whole(), Some(98));
    }

    #[test]
    fn kr_live_limit_qty_skips_unaffordable_share() {
        let mut day = Day::new();
        (day.settings.mode, day.settings.kr_live_order) = (TradingMode::Live, config::OrderKind::Limit);
        day.settings.daily_budget_krw = 10_000;
        day.run();
        assert!(!day.calls().iter().any(|c| c.starts_with("limit:") || c.starts_with("buy:")));
    }

    #[test]
    fn rejected_kr_live_limit_buy_is_reported() {
        let mut day = Day::new();
        (day.settings.mode, day.settings.kr_live_order) = (TradingMode::Live, config::OrderKind::Limit);
        *day.broker.reject_buys_with.lock().unwrap() = Some("price-out-of-range".into());
        day.run();
        assert!(day.fills().is_empty());
        assert!(day.notes.lock().unwrap().iter().any(|n| n.starts_with("매수 실패 122630")), "{:?}", day.notes.lock().unwrap());
    }

    #[test]
    fn both_engines_run_independently() {
        let (paper, live) = (Day::new(), Day::new());
        let (ptx, mut prx) = mpsc::unbounded_channel();
        let (ltx, mut lrx) = mpsc::unbounded_channel();
        let mut m = crate::engine::EngineManager::default();
        for (mode, tx) in [(TradingMode::Paper, ptx), (TradingMode::Live, ltx)] {
            m.handles.insert((Market::Kr, mode), crate::engine::EngineHandle { view: Default::default(), requests: tx, status: crate::engine::EngineStatus::Running });
        }
        paper.run_on(&mut prx, |n| {
            if n == t(10, 0) {
                m.send((Market::Kr, TradingMode::Paper), Request::Stop).unwrap();
            }
        });
        live.run_on(&mut lrx, |_| {});
        assert_eq!(paper.fills(), [fill(Side::Buy, "122630", t(9, 6)), fill(Side::Sell, "122630", t(10, 0))]);
        assert_eq!(live.fills(), [fill(Side::Buy, "122630", t(9, 6)), fill(Side::Sell, "122630", t(15, 15))], "모의 중지가 실전에 닿지 않는다");
        assert_eq!(config::load_state(paper.dir.path()).unwrap().stopped_on, Some(date()));
        assert_eq!(config::load_state(live.dir.path()).unwrap().stopped_on, None);
    }

    #[test]
    fn chart_lines_follow_strategy_and_holding() {
        let rr = StrategyKind::RangeRevert { band_pct: 0.3 };
        let line = |l: &str, p: f64| ChartLine { label: l.into(), price: p };
        assert_eq!(chart_lines(Some(&rr), Some(10_000.0), None, 1.5), vec![line("매수 기준", 9_970.0), line("매도 기준", 10_000.0)]);
        let h = Holding { entry_price: 10_000.0, qty: 1.into() };
        assert_eq!(chart_lines(Some(&StrategyKind::OpenEntry), None, Some(&h), 1.5), vec![line("손절선", 9_850.0)]);
        let risk = Settings::default().risk;
        assert_eq!(trailing_line(Some(10_150.0), &h, &risk), None, "시작 전에는 그리지 않는다");
        assert_eq!(trailing_line(Some(10_300.0), &h, &risk), Some(line("익절선", 10_197.0)));
    }

    #[test]
    fn day_view_carries_minute_chart() {
        let day = Day::new();
        day.run();
        let chart = day.view.lock().unwrap().chart.clone().expect("chart");
        assert_eq!((chart.code.as_str(), chart.name.as_str()), ("122630", "KODEX 레버리지"));
        assert!(!chart.bars.is_empty());
        assert_eq!(chart.fills.iter().map(|f| f.side).collect::<Vec<_>>(), [Side::Buy, Side::Sell]);
    }

    #[test]
    fn chart_name_falls_back_to_broker_name() {
        let mut day = Day::new();
        day.settings.mapping.up.name.clear();
        day.broker.name = "KODEX 레버리지(KIS)".into();
        day.run();
        assert_eq!(day.view.lock().unwrap().chart.as_ref().map(|c| c.name.as_str()), Some("KODEX 레버리지(KIS)"), "설정에 이름이 없으면 분봉 응답의 종목명");
    }

    #[test]
    fn chart_updated_at_is_last_bar_time() {
        let day = Day::new();
        day.broker.bars.lock().unwrap().retain(|b| b.time <= t(10, 0));
        day.run();
        assert_eq!(day.view.lock().unwrap().chart.as_ref().map(|c| c.updated_at), Some(t(10, 0)), "분봉이 끊기면 갱신 시각도 멈춘다");
    }

    #[test]
    fn broker_error_banner_clears_after_clean_tick() {
        let day = Day::new();
        let (_tx, mut rx) = mpsc::unbounded_channel();
        day.run_on(&mut rx, |n| if n == t(10, 0) { day.broker.fail_next_fills.store(1, std::sync::atomic::Ordering::SeqCst) });
        assert_eq!(day.view.lock().unwrap().last_error, None, "다음 틱이 성공하면 체결 조회 실패를 지운다");

        let failed = Day::new();
        failed.broker.fail_next_sells.store(1, std::sync::atomic::Ordering::SeqCst);
        failed.run();
        assert!(failed.view.lock().unwrap().last_error.as_deref().is_some_and(|e| e.starts_with("주문 실패")), "주문 실패는 브로커 조회가 성공해도 남긴다");
    }

    #[test]
    fn basic_deposit_rejection_is_external() {
        assert!(external_reject("TTTC0012U HTTP 200 OK: KIS APBK1681 해당종목은 기본예탁금 충족한 계좌만 매수주문가능합니다").is_some());
        assert!(external_reject("KIS EGW00215 초당 거래건수를 초과하였습니다").is_none());
    }

    #[test]
    fn external_buy_rejection_pauses_and_alerts_once_per_cause() {
        // 밴드 0의 RangeRevert는 매 분봉 진입 신호를 내서 재시도 간격이 드러난다.
        let mut day = Day::new();
        day.settings.mapping.up.strategy = StrategyKind::RangeRevert { band_pct: 0.0 };
        *day.broker.reject_buys_with.lock().unwrap() = Some("TTTC0012U HTTP 200 OK: KIS APBK0952 주문가능금액을 초과 했습니다".into());
        day.run();
        let buys = day.broker.calls.lock().unwrap().iter().filter(|c| c.starts_with("buy:")).count();
        assert!((2..=80).contains(&buys), "09:05~15:15을 5분 간격으로만 다시 산다: {buys}");
        let notes = day.notes.lock().unwrap();
        assert_eq!(notes.iter().filter(|n| n.contains("매수 실패")).count(), 1, "알림(실전은 Slack 포함)은 사유별 하루 한 번: {notes:?}");

        let mut other = Day::new();
        other.settings.mapping.up.strategy = StrategyKind::RangeRevert { band_pct: 0.0 };
        *other.broker.reject_buys_with.lock().unwrap() = Some("KIS EGW00215 초당 거래건수를 초과하였습니다".into());
        other.run();
        let buys = other.broker.calls.lock().unwrap().iter().filter(|c| c.starts_with("buy:")).count();
        assert!(buys > 300, "일시적 거절은 다음 분봉에 다시 산다: {buys}");
    }

    #[test]
    fn disable_during_session_liquidates_then_stops() {
        let day = Day::new();
        day.broker.fail_next_sells.store(2, std::sync::atomic::Ordering::SeqCst);
        let (tx, mut reply) = oneshot::channel();
        assert!(day.run_with(Some((t(10, 0), Request::Shutdown(tx)))), "정리를 마치면 엔진이 끝난다");
        assert_eq!(reply.try_recv(), Ok(None), "장중 끄기는 경고 없이 정리 중으로 둔다");
        assert_eq!(day.fills(), [fill(Side::Buy, "122630", t(9, 6)), fill(Side::Sell, "122630", t(10, 1))], "두 번 실패한 매도를 재시도한다");
        assert_eq!(*day.broker.now.lock().unwrap(), Some(t(10, 2)), "정리가 확인된 틱에서 끝난다");
        assert_eq!(day.record().index_close, None, "장 마감 전에 끝난 날은 실제 장 유형을 채점하지 않는다");

        let stuck = Day::new();
        stuck.broker.fail_next_sells.store(u32::MAX, std::sync::atomic::Ordering::SeqCst);
        let (tx, _reply) = oneshot::channel();
        assert!(stuck.run_with(Some((t(10, 0), Request::Shutdown(tx)))));
        assert_eq!(*stuck.broker.now.lock().unwrap(), Some(t(15, 30)), "정리가 안 되면 장 마감까지 정리 중으로 남는다");
        let notes = stuck.notes.lock().unwrap();
        assert!(notes.iter().any(|n| n.contains("장 마감 후에도 122630")), "{notes:?}");
    }

    #[test]
    fn restart_same_day_keeps_earlier_fills() {
        let day = Day::new();
        let (tx, _reply) = oneshot::channel();
        assert!(day.run_with(Some((t(10, 0), Request::Shutdown(tx)))));
        let first = day.record();
        assert_eq!(first.fills.len(), 2);
        day.run(); // 같은 날 다시 켜짐: 오늘 중지 기록으로 쉬는 실행
        let r = day.record();
        assert_eq!(r.fills, first.fills, "다시 돈 실행이 앞 체결 기록을 지우지 않는다");
        assert_eq!(r.realized_pnl_krw, first.realized_pnl_krw);
        assert_eq!(r.plan, first.plan, "오전 계획은 앞 기록을 유지한다");
    }

    #[test]
    fn kr_cash_cap_applies_to_order_and_pending() {
        let day = Day::new();
        *day.broker.buy_cap.lock().unwrap() = Some(2);
        day.run();
        let r = day.record();
        assert_eq!(r.fills.len(), 2);
        assert!(r.fills.iter().all(|f| f.qty == 2));
        assert!(!day.calls().iter().any(|c| c.starts_with("cancel")));
    }

    #[test]
    fn kr_lookup_failure_skips_order_and_records_signal() {
        let mut day = Day::new();
        day.broker.cap_error = true;
        day.run();
        assert!(day.record().fills.is_empty());
        let failure = day.record().buy_failures.remove(0);
        assert!(!failure.uncertain && failure.signal_time.is_some());
        assert!(failure.reason.contains("lookup failure"));
    }

    #[test]
    fn kr_zero_buying_power_never_submits() {
        let day = Day::new();
        *day.broker.buy_cap.lock().unwrap() = Some(0);
        day.run();
        assert!(!day.calls().iter().any(|c| c.starts_with("buy:")));
        assert!(serde_json::to_value(day.record()).unwrap()["buy_failures"][0]["reason"].is_string());
    }

    #[test]
    fn kr_published_reference_is_stable_on_restart() {
        let day = experiment_day();
        day.write_judgments("", &["a", "b"], Regime::Sideways);
        day.run();
        let path = day.dir.path().join("context/midday.json");
        let original = std::fs::read(&path).unwrap();
        let mut morning = day.record();
        morning.midday_outcome = None;
        morning.midday_index = None;
        journal::save_day(day.dir.path(), &morning).unwrap();
        day.run_from(t(12, 30));
        assert!(std::fs::read(path).unwrap() == original);
    }

    #[test]
    fn kr_score_uses_published_index_and_keeps_execution_index() {
        let day = Day::new();
        day.write_judgments("midday/", &["a", "b"], Regime::Down);
        for bar in day.broker.index_bars.lock().unwrap().iter_mut() {
            if bar.time >= t(12, 30) { bar.close = 1010.0; }
        }
        day.run();
        let r = day.record();
        assert_eq!(r.midday_index, Some(1000.0));
        assert_eq!(r.midday_actual_regime, Some(Regime::Up));
        assert_eq!(r.replan_actual_regime, Some(Regime::Sideways), "오후 매매 방향은 재계획 지수 대비로 따로 남긴다");
        assert_eq!(serde_json::to_value(r).unwrap()["replan_index"], 1010.0);
    }

    #[test]
    fn journal_keeps_each_exit_cause() {
        let day = Day::new();
        day.write_judgments("midday/", &["a", "b"], Regime::Down);
        day.run();
        let r = day.record();
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["exit_reasons"]["1"], "Replan");
        assert_eq!(v["exit_reasons"]["3"], "ForceClose");
    }

    #[test]
    fn journal_saved_after_fill_midday() {
        let day = Day::new();
        let (_tx, mut rx) = mpsc::unbounded_channel();
        let mut at_ten = None;
        day.run_on(&mut rx, |n| if n == t(10, 0) { at_ten = read_json::<DayRecord>(&day.dir.path().join(format!("journal/{}.json", date()))).unwrap() });
        let at_ten = at_ten.expect("10시에 일지가 있어야 한다");
        assert_eq!(at_ten.actual_regime, None, "장중 저장은 실제 장 유형을 채점하지 않는다");
        let fills = at_ten.fills;
        assert_eq!(fills.iter().map(|f| (f.side, f.time)).collect::<Vec<_>>(), [(Side::Buy, t(9, 6))], "체결 직후 일지에 남는다");
    }

    #[test]
    fn journal_retries_read_and_keeps_previous_fills() {
        let previous = Day::new();
        previous.run();
        let mut record = previous.record();
        record.fills.truncate(1);
        record.fills[0].time = t(9, 0);

        let day = Day { broker: carry_broker(), ..Day::new() };
        let path = day.dir.path().join(format!("journal/{}.json", date()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{bad").unwrap();
        let (_tx, mut rx) = mpsc::unbounded_channel();
        day.run_on(&mut rx, |n| {
            if n == t(15, 29) {
                journal::save_day(day.dir.path(), &record).unwrap();
            }
        });
        let fills = day.record().fills;
        assert_eq!(fills.iter().map(|f| f.side).collect::<Vec<_>>(), [Side::Buy, Side::Sell]);
        assert_eq!(fills[0].time, t(9, 0));
        assert_eq!(fills[1].qty, 10);
    }

    #[test]
    fn unreadable_journal_notifies_on_first_failure_and_at_close() {
        let day = Day { broker: carry_broker(), ..Day::new() };
        let path = day.dir.path().join(format!("journal/{}.json", date()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{bad").unwrap();
        day.run();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{bad");
        let today = now_kst().date_naive();
        let errors = events::query(day.dir.path(), Market::Kr, today.pred_opt().unwrap(), today.succ_opt().unwrap(),
            Some(Level::Error), Some("Storage".into()), Some("기존 일지 조회 실패".into()));
        assert_eq!(errors.len(), 1);
        let notes = day.notes.lock().unwrap();
        assert_eq!(notes.iter().filter(|n| n.starts_with("오늘 일지를 읽지 못")).count(), 1);
        assert_eq!(notes.iter().filter(|n| n.starts_with("마감 일지에 체결을 저장하지 못")).count(), 1);
    }

    #[test]
    fn crash_restart_keeps_earlier_fills_once() {
        let day = Day::new();
        // 10:30 틱에서 앱이 죽는다: finish 없이 실행이 끊긴다.
        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (_tx, mut rx) = mpsc::unbounded_channel();
            day.run_on(&mut rx, |n| assert!(n < t(10, 30), "crash"))
        }));
        assert!(crashed.is_err());
        day.run_from(t(11, 0));
        let r = day.record();
        let fills: Vec<_> = r.fills.iter().map(|f| (f.side, f.time)).collect();
        assert_eq!(fills, [(Side::Buy, t(9, 6)), (Side::Sell, t(11, 1))], "재시작 전 체결이 한 번씩 남는다");
    }

    #[test]
    fn crash_after_midday_keeps_scores() {
        let midday_day = || {
            let mut day = Day::new();
            day.settings.mapping.sideways.strategy = crate::strategy::StrategyKind::OpenEntry;
            day.write_judgments("", &["a", "b"], Regime::Sideways);
            day.write_judgments("midday/", &["a", "b", "c"], Regime::Down);
            // 13시부터 지수가 1% 올라 정오 기준(12:50)과 재시작 시각 지수가 다르다.
            for b in day.broker.index_bars.lock().unwrap().iter_mut().filter(|b| b.time >= t(13, 0)) {
                (b.open, b.high, b.low, b.close) = (1010.0, 1010.0, 1010.0, 1010.0);
            }
            day
        };
        let whole = midday_day();
        whole.run();
        let day = midday_day();
        // 정오 재판단 뒤 13:00 틱에서 앱이 죽는다.
        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (_tx, mut rx) = mpsc::unbounded_channel();
            day.run_on(&mut rx, |n| assert!(n < t(13, 0), "crash"))
        }));
        assert!(crashed.is_err());
        day.run_from(t(13, 30));
        let (r, w) = (day.record(), whole.record());
        assert_eq!(w.midday_actual_regime, Some(Regime::Up));
        assert_eq!((r.actual_regime, r.midday_actual_regime), (w.actual_regime, w.midday_actual_regime), "재시작해도 마감 채점이 같다");
    }

    #[test]
    fn only_base_engine_writes_context() {
        let base = Day::new();
        base.run();
        assert!(base.context_written() && base.dir.path().join("context/midday.json").exists());

        let other = Day { base: false, ..Day::new() };
        other.run();
        assert!(!other.context_written(), "기준 엔진이 아니면 latest.json을 쓰지 않는다");
        assert!(!other.dir.path().join("context/midday.json").exists(), "기준 엔진이 아니면 midday.json을 쓰지 않는다");
        assert!(other.dir.path().join(format!("journal/{}.json", date())).exists(), "일지는 엔진마다 쓴다");
    }

    fn experiment_day() -> Day {
        let mut day = Day::new();
        day.settings.engines.paper.rest_on_sideways = true;
        day
    }

    #[test]
    fn sideways_rest_follows_own_engine_setting() {
        for (market, mode, flagged, rests) in [
            (Market::Us, TradingMode::Live, TradingMode::Live, true),
            (Market::Us, TradingMode::Live, TradingMode::Paper, false),
        ] {
            let mut day = Day::new();
            day.settings.market = market;
            day.settings.mode = mode;
            match flagged {
                TradingMode::Paper => day.settings.engines.paper.rest_on_sideways = true,
                TradingMode::Live => day.settings.engines.live.rest_on_sideways = true,
            }
            let vote = Decision::Trade { regime: Regime::Sideways, share: 0.75, voters: vec!["a".into()] };
            let plan = plan_for(&day.settings, date(), vote.clone());
            if rests {
                assert!(plan.instrument.is_none(), "횡보 계획에 주문 종목이 남음");
                let json = serde_json::to_value(plan.decision).unwrap();
                let reason = &json["Rest"]["reason"]["SidewaysVote"];
                assert_eq!(reason["share"], 0.75);
                assert_eq!(reason["voters"], serde_json::json!(["a"]));
                assert_eq!(reason["instrument"], serde_json::to_value(day.settings.mapping.sideways).unwrap());
            } else {
                assert_eq!(plan.decision, vote);
                assert!(plan.instrument.is_some());
            }
        }
    }

    #[test]
    fn sideways_rest_midday_keeps_directional_holding() {
        let day = experiment_day();
        day.write_judgments("midday/", &["a", "b"], Regime::Sideways);
        day.run();
        assert_eq!(day.fills(), [fill(Side::Buy, "122630", t(9, 6)), fill(Side::Sell, "122630", t(15, 15))]);
        let record = day.record();
        let mut json = serde_json::to_value(record).unwrap();
        assert_eq!(json["midday_outcome"]["KeptMorning"]["vote"]["Trade"]["regime"], "sideways");
        json["midday_outcome"]["KeptMorning"].as_object_mut().unwrap().remove("vote");
        let legacy: journal::DayRecord = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(legacy).unwrap(), json, "기존 일지 왕복 보존");
    }

    #[test]
    fn sideways_rest_observes_direction_without_reopening() {
        let day = experiment_day();
        day.write_judgments("", &["a", "b"], Regime::Sideways);
        day.write_judgments("midday/", &["a", "b"], Regime::Down);
        day.run();
        let record = day.record();
        assert!(record.fills.is_empty(), "정오 방향표로 매매함");
        assert_eq!(record.midday_judgments.len(), 2);
        assert!(day.dir.path().join("context/midday.json").exists());
        let outcome = serde_json::to_value(record.midday_outcome).unwrap();
        assert_eq!(outcome["KeptMorning"]["vote"]["Trade"]["regime"], "down");
    }

    #[test]
    fn sideways_rest_keeps_midday_vote_after_user_stop() {
        let day = experiment_day();
        day.write_judgments("", &["a", "b"], Regime::Sideways);
        day.write_judgments("midday/", &["a", "b"], Regime::Down);
        day.run_with_stop(Some(t(10, 0)));
        let record = day.record();
        assert!(record.fills.is_empty());
        let outcome = serde_json::to_value(record.midday_outcome).unwrap();
        assert_eq!(outcome["KeptMorning"]["vote"]["Trade"]["regime"], "down");
    }

    #[test]
    fn sideways_rest_records_midday_after_intraday_restart() {
        let day = experiment_day();
        day.write_judgments("", &["a", "b"], Regime::Sideways);
        day.run();
        let mut morning = day.record();
        morning.midday_outcome = None;
        morning.midday_judgments.clear();
        journal::save_day(day.dir.path(), &morning).unwrap();
        std::fs::remove_file(day.dir.path().join("context/midday.json")).unwrap();
        day.write_judgments("midday/", &["a", "b"], Regime::Up);
        day.run_from(t(11, 0));
        let outcome = serde_json::to_value(day.record().midday_outcome).unwrap();
        assert_eq!(outcome["KeptMorning"]["vote"]["Trade"]["regime"], "up");
        assert!(day.dir.path().join("context/midday.json").exists());
        assert!(day.record().fills.is_empty());
    }

    #[test]
    fn sideways_rest_blocks_manual_resume() {
        let day = experiment_day();
        day.write_judgments("", &["a", "b"], Regime::Sideways);
        day.write_judgments("midday/", &["a", "b"], Regime::Down);
        let reply = day.run_with_resume(t(12, 49));
        assert!(reply.is_err_and(|msg| msg.contains("횡보")), "횡보 쉼이 수동 재개를 막아야 한다");
        assert!(day.record().manual_resumes.is_empty());
    }

    #[test]
    fn sideways_rest_scores_prediction_and_preserves_comparison_instrument() {
        let day = experiment_day();
        day.write_judgments("", &["a", "b"], Regime::Sideways);
        day.run();
        let record = day.record();
        let report = crate::accuracy::report(std::slice::from_ref(&record), 20);
        assert_eq!(report.rest_days, 1);
        assert_eq!((report.ensemble.hits, report.ensemble.total), (1,1));
        let mut mapping = day.settings.mapping.clone();
        mapping.sideways.code = "changed".into();
        let retro = crate::retro::compute(Market::Kr, &record, &BTreeMap::new(), &[], &[], &mapping, &day.settings.risk, &day.settings.times, 0., 0.);
        assert_eq!(retro.instruments[2].code, "069500");
        assert!(retro.segments.is_empty());
    }

    #[test]
    fn midday_switches_regime_and_records() {
        let mut day = Day::new();
        day.settings.mapping.sideways.strategy = crate::strategy::StrategyKind::OpenEntry;
        day.write_judgments("", &["a", "b"], Regime::Sideways);
        day.write_judgments("midday/", &["a", "b", "c"], Regime::Down);
        day.run();
        assert_eq!(
            day.fills(),
            [fill(Side::Buy, "069500", t(9, 6)), fill(Side::Sell, "069500", t(12, 50)), fill(Side::Buy, "252670", t(12, 52)), fill(Side::Sell, "252670", t(15, 15))]
        );
        let r = day.record();
        assert!(matches!(r.plan.decision, Decision::Trade { regime: Regime::Sideways, .. }), "오전 계획은 그대로 기록한다");
        assert!(matches!(&r.midday_outcome, Some(MiddayOutcome::Applied { decision: Decision::Trade { regime: Regime::Down, .. }, .. })), "{:?}", r.midday_outcome);
        let rows = journal::trades_for_day(&r, day.settings.fee_rate);
        for row in rows.iter().filter(|row| row.code == "252670") {
            assert_eq!(row.name, day.settings.mapping.down.name);
        }
        assert_eq!(r.midday_judgments.len(), 3);
        assert_eq!((r.midday_index, r.midday_actual_regime), (Some(1000.0), Some(Regime::Sideways)));
        assert!(day.dir.path().join("context/midday.json").exists());
        let notes = day.notes.lock().unwrap();
        assert!(notes.iter().any(|n| n.starts_with("오후 계획:")), "{notes:?}");
    }

    /// 정오 판단 a·b에 근거를 붙여 하루를 돌리고 "오후 계획" (앱 알림, Slack) 본문을 돌려준다.
    fn midday_messages(a: Regime, b: Regime) -> (String, String) {
        let day = Day::new();
        for (m, regime) in [("a", a), ("b", b)] {
            let mut j = judgment(date(), m, regime);
            j.reasons = vec![format!("주요 근거: {m} 외국인 매도")];
            j.sources = vec!["https://example.org/midday".into()];
            write_json_atomic(&day.dir.path().join(format!("judgments/{}/midday/{m}.json", date())), &j).unwrap();
        }
        day.run();
        let find = |v: &Mutex<Vec<String>>| v.lock().unwrap().iter().find(|m| m.starts_with("오후 계획:")).cloned().unwrap_or_default();
        (find(&day.notes), find(&day.slack))
    }

    #[test]
    fn midday_plan_message_matches_morning_format() {
        let (note, slack) = midday_messages(Regime::Down, Regime::Down);
        assert_eq!(note, "오후 계획: Down (득표 100%, a·b) → 252670 OpenEntry, 투입금 1,000,000원");
        assert_eq!(slack, format!("{note}\n판단 근거 · a\n주요 근거: a 외국인 매도\n반대 근거: 미기록\n이벤트: 미기록\n출처: https://example.org/midday"));
    }

    #[test]
    fn kept_morning_message_shows_midday_vote() {
        let (note, slack) = midday_messages(Regime::Up, Regime::Up);
        assert_eq!(note, "오후 계획: 오전 계획 유지(오전과 같은 장 유형) · 정오 투표 Up (득표 100%, a·b)");
        assert!(slack.starts_with(&note) && slack.contains("주요 근거: a 외국인 매도"), "{slack}");
    }

    #[test]
    fn split_midday_vote_message_has_no_evidence() {
        let (note, slack) = midday_messages(Regime::Down, Regime::Up);
        assert_eq!(note, "오후 계획: 오전 계획 유지(득표 부족 50%)");
        assert_eq!(slack, "", "채택된 장세가 없으면 근거를 붙이지 않고 일반 알림으로 보낸다");
    }

    #[test]
    fn weak_midday_vote_keeps_morning_plan() {
        let mut day = Day::new();
        day.settings.engines.paper.rest_on_weak_evidence = true;
        for m in ["a", "b"] {
            let p = day.dir.path().join(format!("judgments/{}/{m}.json", date()));
            write_json_atomic(&p, &crate::judgment::Judgment { evidence_grade: Some(3), ..judgment(date(), m, Regime::Up) }).unwrap();
        }
        day.write_judgments("midday/", &["a", "b", "c"], Regime::Down);
        day.run();
        assert_eq!(day.fills(), [fill(Side::Buy, "122630", t(9, 6)), fill(Side::Sell, "122630", t(15, 15))]);
        assert_eq!(day.record().midday_outcome, Some(MiddayOutcome::KeptMorning { reason: "근거 약함 3/3".into(), vote: None }));
    }

    #[test]
    fn midday_keeps_morning_when_no_valid_judgments() {
        let day = Day::new();
        let late = crate::judgment::Judgment {
            written_at: chrono::DateTime::parse_from_rfc3339("2026-12-01T12:46:00+09:00").unwrap(),
            ..judgment(date(), "late", Regime::Down)
        };
        write_json_atomic(&day.dir.path().join(format!("judgments/{}/midday/late.json", date())), &late).unwrap();
        day.run();
        assert_eq!(day.fills(), [fill(Side::Buy, "122630", t(9, 6)), fill(Side::Sell, "122630", t(15, 15))]);
        let r = day.record();
        assert!(matches!(r.midday_outcome, Some(MiddayOutcome::KeptMorning { .. })), "{:?}", r.midday_outcome);
        assert!(r.midday_judgments.is_empty());
    }

    #[test]
    fn midday_skipped_after_user_stop() {
        let day = Day::new();
        write_json_atomic(&day.dir.path().join("context/midday.json"), &"어제 파일").unwrap();
        day.write_judgments("midday/", &["a", "b", "c"], Regime::Down);
        day.run_with_stop(Some(t(10, 0)));
        assert_eq!(day.fills(), [fill(Side::Buy, "122630", t(9, 6)), fill(Side::Sell, "122630", t(10, 0))]);
        let r = day.record();
        assert!(matches!(r.midday_outcome, Some(MiddayOutcome::Skipped { .. })), "{:?}", r.midday_outcome);
        assert_eq!(r.midday_judgments.len(), 3, "건너뛴 날도 정오 채점용으로 판단을 남긴다");
        assert!(!day.dir.path().join("context/midday.json").exists(), "적격하지 않은 날은 정오 상황 파일을 쓰지 않는다");
    }

    #[test]
    fn midday_resumes_invalidated_day() {
        let mut day = Day::new();
        let index: Vec<Bar> = flat(1000.0).into_iter().map(|b| if b.time >= t(9, 30) { Bar { open: 990.0, close: 990.0, ..b } } else { b }).collect();
        day.broker = FakeBroker::new(flat(10_000.0), index, 10_000_000.0);
        day.write_judgments("midday/", &["a", "b", "c"], Regime::Down);
        day.run();
        assert_eq!(
            day.fills(),
            [fill(Side::Buy, "122630", t(9, 6)), fill(Side::Sell, "122630", t(9, 30)), fill(Side::Buy, "252670", t(12, 52)), fill(Side::Sell, "252670", t(15, 15))]
        );
        assert!(matches!(day.record().midday_outcome, Some(MiddayOutcome::Applied { .. })));
        let notes = day.notes.lock().unwrap();
        assert!(notes.iter().any(|n| n == "판단 틀림으로 오늘 거래 종료: 지수 시가 1000.00 → 현재 990.00 (-1.00%) · 12:50 정오 재판단에서 재개될 수 있습니다"), "{notes:?}");
    }

    #[test]
    fn resume_uses_midday_set_when_present() {
        let mut day = Day::new(); // 오전 a·b 상승
        let index: Vec<Bar> = flat(1000.0).into_iter().map(|b| if b.time >= t(9, 30) { Bar { open: 990.0, close: 990.0, ..b } } else { b }).collect();
        day.broker = FakeBroker::new(flat(10_000.0), index, 10_000_000.0);
        day.write_judgments("midday/", &["a", "b", "c"], Regime::Down);
        let reply = day.run_with_resume(t(10, 0));
        assert!(reply.as_ref().is_ok_and(|m| m.contains("정오")), "{reply:?}");
        assert_eq!(
            day.fills(),
            [fill(Side::Buy, "122630", t(9, 6)), fill(Side::Sell, "122630", t(9, 30)), fill(Side::Buy, "252670", t(10, 2)), fill(Side::Sell, "252670", t(15, 15))],
            "오전 세트였다면 122630을 다시 샀다"
        );
        assert_eq!(day.record().manual_resumes, [t(10, 0)]);
    }

    #[test]
    fn can_resume_flags() {
        let times = DayTimes::from(&Settings::default().times).unwrap();
        let rest = Decision::Rest { reason: RestReason::LowShare { share: 0.5 } };
        let trade = Decision::Trade { regime: Regime::Up, share: 1.0, voters: vec![] };
        let facts = |ended, decision| ResumeFacts {
            mode: TradingMode::Paper,
            now: t(11, 0),
            times: &times,
            startup: StartupMode::Normal,
            halted: false,
            ended,
            decision,
            holding: false,
            realized_pnl: 0.0,
            daily_loss_krw: 20_000.0,
            entries: 1,
            max_entries: 3,
            entries_blocked: false,
            budget_krw: 1_000_000,
            positions_unknown: false,
            monthly_checked: true,
        };
        assert_eq!(resume_allowed(&facts(Some(ExitReason::Invalidated), &trade)), Ok(true), "종료");
        assert_eq!(resume_allowed(&facts(None, &rest)), Ok(true), "쉼");
        assert_eq!(resume_allowed(&ResumeFacts { entries: 3, ..facts(None, &rest) }), Err("진입 횟수 소진".to_string()));
        assert_eq!(resume_allowed(&ResumeFacts { entries_blocked: true, ..facts(None, &rest) }), Err("매수 결과 불명으로 오늘 진입 차단".to_string()));
        assert_eq!(resume_allowed(&ResumeFacts { now: t(15, 15), ..facts(None, &rest) }), Ok(false), "15:15부터는 버튼을 숨긴다");
        assert_eq!(resume_allowed(&ResumeFacts { now: t(8, 55), ..facts(None, &rest) }), Ok(false), "진입 시작 전에는 버튼을 숨긴다");
        assert_eq!(resume_allowed(&ResumeFacts { monthly_checked: false, ..facts(None, &rest) }), Err("월 손실 검사 미실행".to_string()));
    }

    #[test]
    fn resume_refusal_notifies() {
        let day = Day::new(); // 오전 상승 거래 중
        let reply = day.run_with_resume(t(10, 0));
        assert!(reply.is_err(), "{reply:?}");
        let notes = day.notes.lock().unwrap();
        assert!(notes.iter().any(|n| n.starts_with("거래 재개 거부:")), "{notes:?}");
    }

    #[test]
    fn force_close_sells_old_holding_when_new_feed_never_arrives() {
        let mut day = Day::new(); // 오전 상승 → 122630
        day.write_judgments("midday/", &["a", "b", "c"], Regime::Down);
        let bars: Vec<Bar> = flat(10_000.0).into_iter().filter(|b| b.time <= t(12, 50)).collect();
        day.broker = FakeBroker::new(bars, flat(1000.0), 10_000_000.0);
        day.broker.silent_codes.lock().unwrap().push("252670".into());
        day.broker.fail_next_sells.store(1, std::sync::atomic::Ordering::SeqCst); // 12:50 갈아타기 매도 실패
        day.run();
        // 가짜 체결 시각은 마지막으로 보인 분봉(12:50)이다. 매도는 15:15 강제 정리에서 나간다.
        assert_eq!(day.fills(), [fill(Side::Buy, "122630", t(9, 6)), fill(Side::Sell, "122630", t(12, 50))]);
        assert_eq!(day.record().exit_reason, Some(ExitReason::ForceClose));
    }

    fn afternoon_range_day(mode: TradingMode) -> Day {
        let mut day = Day::new();
        day.settings.mode = mode;
        std::fs::remove_dir_all(day.dir.path().join("judgments")).unwrap();
        day.write_judgments("midday/", &["a", "b"], Regime::Sideways);
        let mut bars = flat(9950.0);
        bars[231].open = 10_000.0; // 재계획 다음 완성 봉인 12:51에 신호
        day.broker = FakeBroker::new(bars, flat(1000.0), 10_000_000.0);
        day
    }

    #[test]
    fn afternoon_range_times_out_only_in_kr_live() {
        let paper = afternoon_range_day(TradingMode::Paper);
        paper.run();
        assert_eq!(paper.fills(), [fill(Side::Buy, "069500", t(12, 52)), fill(Side::Sell, "069500", t(15, 15))]);
        let live = afternoon_range_day(TradingMode::Live);
        live.run();
        assert_eq!(live.fills(), [fill(Side::Buy, "069500", t(12, 52)), fill(Side::Sell, "069500", t(13, 37))]);
        assert_eq!(live.record().exit_label(1), Some("보유 시간 만료"));
    }

    #[test]
    fn afternoon_range_early_recovery_does_not_reenter() {
        let day = afternoon_range_day(TradingMode::Live);
        day.broker.bars.lock().unwrap()[240].close = 10_010.0;
        day.run();
        assert_eq!(day.fills(), [fill(Side::Buy, "069500", t(12, 52)), fill(Side::Sell, "069500", t(13, 1))]);
        assert_eq!(day.record().exit_label(1), Some("전략 매도"));
    }

    #[test]
    fn midday_replan_bases_on_first_bar_after_replan() {
        let mut day = Day::new();
        std::fs::remove_dir_all(day.dir.path().join("judgments")).unwrap(); // 오전 NoJudgments
        day.write_judgments("midday/", &["a", "b", "c"], Regime::Sideways);
        let mut bars = flat(9_900.0);
        bars[0].open = 10_000.0; // 09:00 시가 기준이면 9,900은 -1%라 바로 산다
        day.broker = FakeBroker::new(bars, flat(1000.0), 10_000_000.0);
        day.run();
        let r = day.record();
        assert_eq!(r.plan.decision, Decision::Rest { reason: RestReason::NoJudgments });
        assert!(matches!(r.midday_outcome, Some(MiddayOutcome::Applied { .. })), "{:?}", r.midday_outcome);
        assert_eq!(day.fills(), [], "기준가는 12:50 뒤 첫 분봉 시가(9,900)다");
    }

    #[test]
    fn midday_eligibility_rules() {
        let trade = Decision::Trade { regime: Regime::Up, share: 1.0, voters: vec![] };
        let rest = |reason| Decision::Rest { reason };
        let ok = |ended, d: &Decision| midday_eligible(ended, d, StartupMode::Normal, false, false, 0.0, 20_000.0);
        assert!(ok(None, &trade).is_ok());
        assert!(ok(Some(ExitReason::Invalidated), &trade).is_ok());
        assert!(ok(None, &rest(RestReason::LowShare { share: 0.5 })).is_ok());
        assert!(ok(None, &rest(RestReason::NoJudgments)).is_ok());
        assert!(ok(None, &rest(RestReason::WeakEvidence { weak: 2, total: 3 })).is_ok(), "근거 약함 쉼도 정오에 다시 판단");
        assert!(ok(Some(ExitReason::DailyLossLimit), &trade).is_err());
        assert!(ok(None, &rest(RestReason::NotTradingDay)).is_err());
        assert!(midday_eligible(None, &trade, StartupMode::ExitOnly, false, false, 0.0, 20_000.0).is_err());
        assert!(midday_eligible(None, &trade, StartupMode::Normal, true, false, 0.0, 20_000.0).is_err());
        assert!(midday_eligible(None, &trade, StartupMode::Normal, false, true, 0.0, 20_000.0).is_err());
        assert!(midday_eligible(None, &trade, StartupMode::Normal, false, false, -20_000.0, 20_000.0).is_err(), "실현 손익이 이미 일일 한도");
    }

    #[test]
    fn retro_context_written_at_close() {
        let day = Day::new();
        day.run();
        let v: serde_json::Value = read_json(&day.dir.path().join("context/retro/paper.json")).unwrap().expect("retro/paper.json");
        assert_eq!(v["retro"]["date"], date().to_string());
        assert_eq!(v["actual_regime"], "sideways", "판단 채점용 실제 장 유형");
    }

    #[test]
    fn restart_after_close_writes_missing_retro_context() {
        let day = Day::new();
        day.run();
        let retro = day.dir.path().join("context/retro/paper.json");
        std::fs::remove_file(&retro).unwrap();
        day.run_ticks(vec![t(15, 40)]);
        let v: serde_json::Value = read_json(&retro).unwrap().expect("마감 뒤 재시작이 회고 입력을 다시 쓴다");
        assert_eq!(v["retro"]["date"], date().to_string());
        assert_eq!(v["actual_regime"], "sideways");
    }

    #[test]
    fn restart_after_close_without_journal_stays_idle() {
        let day = Day::new();
        day.run_ticks(vec![t(15, 40)]);
        assert!(!day.dir.path().join("context/retro/paper.json").exists(), "오늘 돌지 않은 엔진은 마감 뒤 켜도 쉰다");
    }

    #[test]
    fn retro_context_written_by_non_base_engine_too() {
        let other = Day { base: false, ..Day::new() };
        other.run();
        assert!(other.dir.path().join("context/retro/paper.json").exists(), "실전이 기준 엔진인 날에도 모의 회고 입력이 생긴다");
    }

    #[test]
    fn runtime_day_with_fake_broker() {
        let day = Day::new();
        day.run();
        let fills = day.broker.fills.lock().unwrap().clone();
        assert_eq!(fills.iter().map(|f| (f.side, f.qty, f.time)).collect::<Vec<_>>(), [(Side::Buy, 100.into(), t(9, 6)), (Side::Sell, 100.into(), t(15, 15))]);
        let r = day.record();
        assert!(matches!(r.plan.decision, Decision::Trade { regime: Regime::Up, .. }));
        assert_eq!(r.judgments.len(), 2);
        assert_eq!(r.fills.len(), 2);
        assert_eq!(r.exit_reason, Some(ExitReason::ForceClose));
        assert_eq!(r.actual_regime, Some(Regime::Sideways));
        assert!(day.context_written());

        let closed = Day::new();
        let mut broker = FakeBroker::new(flat(10_000.0), flat(1000.0), 10_000_000.0);
        broker.trading_day = false;
        let closed = Day { broker, ..closed };
        closed.run();
        assert!(closed.broker.fills.lock().unwrap().is_empty());
        assert_eq!(closed.record().plan.decision, Decision::Rest { reason: RestReason::NotTradingDay });
        assert!(!closed.context_written(), "휴장일에는 컨텍스트를 갱신하지 않는다");
    }

    #[test]
    fn runtime_rests_without_budget_or_with_corrupt_journal() {
        let day = Day::new();
        let day = Day { settings: Settings::default(), ..day };
        day.run();
        assert!(day.broker.fills.lock().unwrap().is_empty());
        assert_eq!(day.record().plan.decision, Decision::Rest { reason: RestReason::NoBudget });

        let corrupt = Day::new();
        std::fs::create_dir_all(corrupt.dir.path().join("journal")).unwrap();
        std::fs::write(corrupt.dir.path().join("journal/2026-11-30.json"), "{bad").unwrap();
        corrupt.run();
        assert!(corrupt.broker.fills.lock().unwrap().is_empty());
        assert!(!corrupt.notes.lock().unwrap().is_empty(), "손상된 일지는 알린다");
    }

    #[test]
    fn sleep_until_follows_wall_clock_not_monotonic() {
        let target = Market::Kr.at(date(), t(8, 30));
        let calls = std::sync::atomic::AtomicU32::new(0);
        // 잠자기에서 깨어난 것처럼 두 번째 조회부터 벽시계가 목표를 넘었다.
        let now = || {
            if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                target - chrono::Duration::hours(15)
            } else {
                target + chrono::Duration::seconds(1)
            }
        };
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        let started = std::time::Instant::now();
        assert!(rt.block_on(sleep_until(target, now, std::time::Duration::from_millis(5), None)).is_none());
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn positions_error_rests_for_the_day() {
        let day = Day::new();
        day.broker.fail_next_positions.store(u32::MAX, std::sync::atomic::Ordering::SeqCst);
        day.run();
        assert!(day.broker.fills.lock().unwrap().is_empty());
        assert_eq!(day.record().plan.decision, Decision::Rest { reason: RestReason::DataError });
    }

    fn carry_broker() -> FakeBroker {
        let b = FakeBroker::new(flat(10_000.0), flat(1000.0), 10_000_000.0);
        b.positions.lock().unwrap().push(crate::broker::Position { code: "122630".into(), qty: 10.into(), avg_price: 9_000.0, ..Default::default() });
        b
    }

    #[test]
    fn positions_error_is_retried_and_carryover_sold() {
        let mut day = Day::new();
        day.broker = carry_broker();
        day.broker.fail_next_positions.store(2, std::sync::atomic::Ordering::SeqCst); // 시작 + 첫 틱
        day.run();
        let fills: Vec<(Side, u64)> = day.broker.fills.lock().unwrap().iter().map(|f| (f.side, f.qty.whole().unwrap())).collect();
        assert_eq!(fills, [(Side::Sell, 10)], "잔고를 다시 읽으면 이월분만 팔고 새로 사지 않는다");
        let r = day.record();
        assert!(r.carryover);
        assert_eq!(r.plan.decision, Decision::Rest { reason: RestReason::DataError });
    }

    #[test]
    fn carryover_still_held_at_finish_notifies() {
        let mut day = Day::new();
        day.broker = carry_broker();
        day.broker.fail_next_sells.store(u32::MAX, std::sync::atomic::Ordering::SeqCst);
        day.run();
        let notes = day.notes.lock().unwrap();
        assert!(notes.iter().any(|n| n.contains("이월분 122630 10주")), "{notes:?}");
    }

    /// 직전 거래일(11/30) 장 마감에 122630 10주를 9,000원에 야간 매수했고, 08:50부터 전일 종가 시세가 보인다.
    fn overnight_day() -> Day {
        let day = Day { broker: carry_broker(), ..Day::new() };
        day.broker.bars.lock().unwrap().insert(0, Bar { time: t(8, 50), open: 10_000.0, high: 10_000.0, low: 10_000.0, close: 10_000.0, volume: 1 });
        let prev = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        let mut r = crate::journal::tests::record(prev, None, vec![]);
        r.overnight = Some(crate::journal::OvernightBuy { code: "122630".into(), qty: 10, avg_price: 9_000.0 });
        crate::journal::save_day(day.dir.path(), &r).unwrap();
        day
    }

    #[test]
    fn overnight_carry_sold_before_open() {
        let day = overnight_day();
        day.run();
        let fills = day.broker.fills.lock().unwrap().clone();
        assert!(fills[0].side == Side::Sell && fills[0].time < t(9, 0), "장 시작 전 동시호가에 판다: {fills:?}");
        let r = day.record();
        assert_eq!((r.overnight_pnl_krw, r.carryover_pnl_krw), (10_000.0, 0.0));
        assert_eq!(r.exit_reasons.get(&0), Some(&Some(ExitReason::Overnight)), "첫 체결이 야간분 매도다");
    }

    #[test]
    fn overnight_unfilled_falls_back_to_carry_sell() {
        let day = overnight_day();
        day.broker.fail_next_sells.store(1, std::sync::atomic::Ordering::SeqCst);
        day.run();
        let fills = day.broker.fills.lock().unwrap().clone();
        assert!(fills[0].side == Side::Sell && fills[0].time >= t(9, 0), "동시호가 주문이 실패하면 장중에 판다: {fills:?}");
        let r = day.record();
        assert_eq!((r.overnight_pnl_krw, r.carryover_pnl_krw), (10_000.0, 0.0));
        assert_eq!(r.exit_reasons.get(&0), Some(&Some(ExitReason::Overnight)), "첫 체결이 야간분 매도다");
    }

    /// 국장 실전·지정가 엔진. `on`이면 122630(하네스 분봉 종목)으로 야간 매수를 켠다. 일봉은 밤 변동성 1.026%.
    fn overnight_live_day(on: bool) -> Day {
        let mut day = Day::new();
        (day.settings.mode, day.settings.kr_live_order) = (TradingMode::Live, config::OrderKind::Limit);
        day.settings.overnight = on.then(|| config::OvernightSettings { enabled: true, code: "122630".into(), ..Default::default() });
        *day.broker.daily.lock().unwrap() = crate::overnight::tests::rows(1.0);
        day
    }

    fn limit_calls(day: &Day) -> usize {
        day.calls().iter().filter(|c| c.starts_with("limit:")).count()
    }

    #[test]
    fn overnight_buys_at_close_and_records() {
        let (off, on) = (overnight_live_day(false), overnight_live_day(true));
        off.run();
        on.run();
        assert_eq!(limit_calls(&on), limit_calls(&off) + 1, "야간 매수 주문 하나");
        let last = on.calls().into_iter().rfind(|c| !c.starts_with("bars:"));
        assert_eq!(last.as_deref(), Some("limit:122630@10030"), "강제 정리 뒤 마지막 주문(kr_limit_offset_pct 0.3%)");
        // 1,000,000 × min(1, 0.5 ÷ 1.026) ÷ 10,030 = 48.6
        assert_eq!(on.record().overnight, Some(crate::journal::OvernightBuy { code: "122630".into(), qty: 48, avg_price: 10_000.0 }));
        assert_eq!(on.record().realized_pnl_krw, off.record().realized_pnl_krw, "야간 체결은 데이트레이딩 손익에 섞이지 않는다");
        assert!(!on.notes.lock().unwrap().iter().any(|n| n.contains("계획에 없는 체결")));
    }

    #[test]
    fn overnight_skips_friday() {
        let (mut keep, mut skip) = (overnight_live_day(true), overnight_live_day(true));
        for d in [&mut keep, &mut skip] {
            d.date = date() + chrono::Days::new(3); // 12/04 금요일
            d.write_judgments("", &["a", "b"], Regime::Up);
        }
        keep.settings.overnight.as_mut().unwrap().skip_friday = false;
        keep.run();
        skip.run();
        assert_eq!(limit_calls(&skip) + 1, limit_calls(&keep), "금요일에는 야간 매수 주문을 내지 않는다");
        assert_eq!(skip.record().overnight, None);
    }

    #[test]
    fn overnight_monthly_stop_skips_buy() {
        let (off, on) = (overnight_live_day(false), overnight_live_day(true));
        // date()가 월초라 같은 날 앞선 실행의 일지로 넣는다. 예산 1,000,000 × 6% = 60,000을 넘는 야간 손실
        let mut r = crate::journal::tests::record(date(), None, vec![]);
        (r.mode, r.overnight_pnl_krw) = (TradingMode::Live, -60_001.0);
        crate::journal::save_day(on.dir.path(), &r).unwrap();
        crate::journal::save_day(off.dir.path(), &r).unwrap();
        off.run();
        on.run();
        assert_eq!(limit_calls(&on), limit_calls(&off), "야간 월 멈춤이면 주문하지 않는다");
        assert_eq!(on.record().overnight, None);
    }

    #[test]
    fn overnight_skipped_when_day_trade_not_flat() {
        let (off, on) = (overnight_live_day(false), overnight_live_day(true));
        for d in [&off, &on] {
            d.broker.fail_next_sells.store(u32::MAX, std::sync::atomic::Ordering::SeqCst);
        }
        off.run();
        on.run();
        assert_eq!(limit_calls(&on), limit_calls(&off), "데이트레이딩이 정리되지 않으면 사지 않는다");
        assert_eq!(on.record().overnight, None);
    }

    #[test]
    fn overnight_restart_recovers_from_fills_without_new_order() {
        let day = overnight_live_day(true);
        day.run();
        let first = day.record().overnight;
        assert!(first.is_some());
        // 15:22~15:31 사이에 죽은 상황: 일지에 overnight 가 없고 마감 처리(회고 입력)도 안 됐다
        let mut r = day.record();
        r.overnight = None;
        write_json_atomic(&day.dir.path().join(format!("journal/{}.json", date())), &r).unwrap();
        std::fs::remove_file(day.dir.path().join("context/retro/live.json")).unwrap();
        let before = day.calls().len();
        day.run_from(t(15, 26));
        let again: Vec<String> = day.calls()[before..].to_vec();
        assert!(!again.iter().any(|c| c.starts_with("limit:") || c.starts_with("sell:")), "새 주문 없이 복구한다: {again:?}");
        assert_eq!(day.record().overnight, first);
    }

    #[test]
    fn overnight_restart_after_order_does_not_order_again() {
        let day = overnight_live_day(true);
        *day.broker.hold_limits_from.lock().unwrap() = Some(t(15, 20));
        // 15:22 주문 뒤 체결(15:30) 전에 죽은 상황: 마감 처리(회고 입력)가 없다
        day.run_ticks(day_ticks().into_iter().filter(|n| *n <= t(15, 22)).collect());
        assert!(day.calls().iter().any(|c| c == "limit:122630@10030"), "앞 실행이 야간 주문을 냈다");
        let _ = std::fs::remove_file(day.dir.path().join("context/retro/live.json"));
        let before = day.calls().len();
        day.run_from(t(15, 23));
        let again: Vec<String> = day.calls()[before..].to_vec();
        assert!(!again.iter().any(|c| c.starts_with("limit:")), "재시작은 야간 주문을 다시 내지 않는다: {again:?}");
    }

    #[test]
    fn overnight_shutdown_cancels_unfilled_order() {
        let day = overnight_live_day(true);
        *day.broker.hold_limits_from.lock().unwrap() = Some(t(15, 20));
        let (tx, _rx) = oneshot::channel();
        assert!(day.run_with(Some((t(15, 24), Request::Shutdown(tx)))));
        assert!(day.calls().iter().any(|c| c == "cancel:held@15:24"), "끄면 미체결 야간 주문을 바로 취소한다");
    }

    #[test]
    fn overnight_stop_cancels_unfilled_order() {
        let day = overnight_live_day(true);
        *day.broker.hold_limits_from.lock().unwrap() = Some(t(15, 20));
        day.run_with_stop(Some(t(15, 24)));
        assert!(day.calls().iter().any(|c| c == "cancel:held@15:24"), "오늘 중지도 마감 체결 전에 야간 주문을 취소한다: {:?}", day.calls().iter().filter(|c| c.starts_with("cancel:")).collect::<Vec<_>>());
    }

    #[test]
    fn recover_overnight_ignores_fills_before_force_close() {
        let f = |side, qty: u64, price, time| Fill { side, code: "122630".into(), qty: qty.into(), price, time };
        let fills = [f(Side::Buy, 5, 10_000.0, t(9, 10)), f(Side::Sell, 5, 10_000.0, t(15, 15)), f(Side::Buy, 3, 10_100.0, t(15, 30))];
        assert_eq!(recover_overnight(&fills, "122630", t(15, 15)), Some(crate::journal::OvernightBuy { code: "122630".into(), qty: 3, avg_price: 10_100.0 }));
        assert_eq!(recover_overnight(&fills[..2], "122630", t(15, 15)), None, "강제 정리 전 매수는 야간분이 아니다");
    }

    #[test]
    fn compounded_budget_adds_pnl_since_budget_was_set() {
        let d = |day| NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        let base = config::BudgetBase { budget: 1_000_000, since: d(2) };
        let days = [(d(1), -50_000.0), (d(2), 30_000.0), (d(3), -10_000.5), (d(4), 99_000.0)];
        assert_eq!(compounded_budget(1_000_000, Some(&base), &days, d(4)), (1_019_999, base.clone()), "기준일 전과 오늘 손익은 넣지 않는다");
        assert_eq!(compounded_budget(2_000_000, Some(&base), &days, d(4)), (2_000_000, config::BudgetBase { budget: 2_000_000, since: d(4) }), "투입금을 바꾸면 기준을 다시 잡는다");
    }

    #[test]
    fn us_month_value_adds_this_months_pnl_to_base() {
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        let days = [(d(11, 28), -9.0), (d(12, 1), -3.0), (d(12, 2), 1.5)];
        assert_eq!(us_month_value("미장", 100.0, &days, "2026-12").unwrap(), 98.5);
        assert!(us_month_value("미장", 0.0, &days, "2026-12").is_err(), "기준 금액이 없으면 판단하지 않는다");
    }

    fn save_baseline(day: &Day, value_krw: f64, mode: crate::config::TradingMode) {
        let st = config::RuntimeState { monthly_baseline: Some(MonthlyBaseline { month: "2026-12".into(), value_krw, mode }), ..Default::default() };
        config::save_state(day.dir.path(), &st).unwrap();
    }

    fn kis_live_plan(day: &Day) -> (Decision, bool) {
        let today = date().succ_opt().unwrap();
        let votes = [judgment(today, "a", Regime::Up)];
        let notify = |msg: &str| day.notes.lock().unwrap().push(msg.to_owned());
        let mut notice = None;
        let decision = tauri::async_runtime::block_on(plan_decision(&day.broker, &day.settings, day.dir.path(), today, &votes, &notify, &mut notice));
        if let Some(message) = notice {
            assert_eq!(day.notes.lock().unwrap().last(), Some(&message));
        }
        decision
    }

    fn kis_live_day(budget: u64, old_equity: f64) -> Day {
        let mut day = Day::new();
        day.settings.mode = TradingMode::Live;
        day.settings.daily_budget_krw = budget;
        save_baseline(&day, old_equity, TradingMode::Live);
        let mut previous = journal::tests::record(date(), None, vec![]);
        previous.mode = TradingMode::Live;
        previous.realized_pnl_krw = -70_000.0;
        previous.carryover_pnl_krw = -10_000.0;
        journal::save_day(day.dir.path(), &previous).unwrap();
        day
    }

    #[test]
    fn kis_live_month_ignores_withdrawal_and_uses_new_budget() {
        let day = kis_live_day(2_000_000, 20_000_000.0);
        assert!(matches!(kis_live_plan(&day), (Decision::Trade { .. }, true)));
        assert_eq!(config::load_state(day.dir.path()).unwrap().monthly_baseline.unwrap().value_krw, 2_000_000.0);
    }

    #[test]
    fn kis_live_month_halts_at_limit_despite_deposit() {
        let day = kis_live_day(1_000_000, 5_000_000.0);
        assert_eq!(kis_live_plan(&day), (Decision::Rest { reason: RestReason::Halted }, false));
        let notes = day.notes.lock().unwrap();
        assert!(notes.iter().any(|msg| msg.contains("이번 달 누적 손실 80,000원")
            && msg.contains("한도 80,000원")
            && msg.contains("계속 거래하려면 설정 > 투입금과 위험 한도 > 실전에서 월 손실 한도(%)를 올리세요")), "{notes:?}");
        assert!(!config::load_state(day.dir.path()).unwrap().halted);
    }

    #[test]
    fn kis_live_month_higher_limit_allows_next_plan() {
        let mut day = kis_live_day(1_000_000, 5_000_000.0);
        assert_eq!(kis_live_plan(&day).0, Decision::Rest { reason: RestReason::Halted });
        day.settings.risk.monthly_loss_pct = 9.0;
        assert!(matches!(kis_live_plan(&day), (Decision::Trade { .. }, true)));
    }

    #[test]
    fn kis_live_month_restart_rechecks_and_notifies_again() {
        let day = kis_live_day(1_000_000, 5_000_000.0);
        for _ in 0..2 {
            assert_eq!(kis_live_plan(&day).0, Decision::Rest { reason: RestReason::Halted });
        }
        assert_eq!(day.notes.lock().unwrap().len(), 2);
    }

    #[test]
    fn kis_live_month_zero_budget_rests() {
        let day = kis_live_day(0, 20_000_000.0);
        assert_eq!(kis_live_plan(&day), (Decision::Rest { reason: RestReason::NoBudget }, true));
        assert!(!config::load_state(day.dir.path()).unwrap().halted);
    }

    #[test]
    fn monthly_baseline_is_per_mode() {
        let mut day = Day::new();
        day.settings.mode = crate::config::TradingMode::Live;
        save_baseline(&day, 20_000_000.0, crate::config::TradingMode::Paper);
        day.run();
        assert!(!day.broker.fills.lock().unwrap().is_empty(), "다른 모드의 기준으로 정지하지 않는다");
        let b = config::load_state(day.dir.path()).unwrap().monthly_baseline.unwrap();
        assert_eq!((b.mode, b.value_krw), (crate::config::TradingMode::Live, day.settings.daily_budget_krw as f64));
        assert_eq!(day.record().mode, crate::config::TradingMode::Live);
    }

    #[test]
    fn monthly_halt_then_resume_rebaselines() {
        let day = Day::new();
        save_baseline(&day, 20_000_000.0, crate::config::TradingMode::Paper);
        day.run();
        assert!(day.broker.fills.lock().unwrap().is_empty());
        assert!(config::load_state(day.dir.path()).unwrap().halted);

        crate::commands::resume_in(day.dir.path()).unwrap();
        day.run();
        assert!(!day.broker.fills.lock().unwrap().is_empty(), "재개하면 지금 평가액을 새 기준으로 다시 거래한다");
        let st = config::load_state(day.dir.path()).unwrap();
        assert!(!st.halted);
        assert_eq!(st.monthly_baseline.map(|b| b.value_krw), Some(10_000_000.0));
    }

    #[test]
    fn unknown_buy_outcome_blocks_further_entries() {
        let mut day = Day::new();
        day.settings.mapping.up.strategy = crate::strategy::StrategyKind::RangeRevert { band_pct: 0.3 };
        let mut bars = flat(9_960.0);
        bars[0].open = 10_000.0; // 시가 대비 -0.4%라 평탄하면 매 봉 진입 신호가 난다
        day.broker = FakeBroker::new(bars, flat(1000.0), 10_000_000.0);
        day.broker.unknown_next_buys.store(1, std::sync::atomic::Ordering::SeqCst);
        day.run();
        let fills = day.broker.fills.lock().unwrap().clone();
        assert!(fills.iter().all(|f| f.side != Side::Buy), "결과 불명 매수 뒤에는 다시 사지 않는다: {fills:?}");
    }

    #[test]
    fn force_close_fires_without_new_bars() {
        let mut day = Day::new();
        let bars: Vec<Bar> = flat(10_000.0).into_iter().filter(|b| b.time < t(15, 15)).collect();
        day.broker = FakeBroker::new(bars, flat(1000.0), 10_000_000.0);
        day.run();
        let sides: Vec<Side> = day.broker.fills.lock().unwrap().iter().map(|f| f.side).collect();
        assert_eq!(sides, [Side::Buy, Side::Sell]);
        assert_eq!(day.record().exit_reason, Some(ExitReason::ForceClose));
    }

    #[test]
    fn repeated_sell_failure_notifies_and_keeps_retrying() {
        let day = Day::new();
        day.broker.fail_next_sells.store(3, std::sync::atomic::Ordering::SeqCst);
        day.run();
        let fills = day.broker.fills.lock().unwrap().clone();
        assert_eq!(fills.last().map(|f| (f.side, f.time)), Some((Side::Sell, t(15, 18))));
        let notes = day.notes.lock().unwrap();
        assert_eq!(notes.iter().filter(|n| n.contains("3회 연속")).count(), 1, "{notes:?}");
    }
}
