use std::collections::BTreeMap;
use std::ops::Bound;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveTime};
use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_notification::NotificationExt;
use tokio::sync::mpsc;

use crate::broker::{Broker, Fill, Position, Rejected, Side};
use crate::clock::{kst, now_kst, parse_hm};
use crate::config::{self, MonthlyBaseline, Settings, TradingMode};
use crate::judgment::{load_judgments, Judgment, Regime};
use crate::risk::{monthly_halt, DayTimes, Holding};
use crate::scoring::{actual_regime, rolling_scores};
use crate::session::{Action, DayPlan, DaySession};
use crate::strategy::Bar;
use crate::vote::{decide, Decision, RestReason};
use crate::{context, journal, storage};

/// KRX 정규장 시작(설계 3절). 설정값이 아니라 거래소 시간이다.
pub fn market_open() -> NaiveTime {
    NaiveTime::from_hms_opt(9, 0, 0).expect("valid time")
}

/// 잠자기 방지 시작(설계 6.7.1 "장중 08:30–15:30"). 끝은 설정의 day_close다.
fn awake_from() -> NaiveTime {
    NaiveTime::from_hms_opt(8, 30, 0).expect("valid time")
}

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

/// 화면(Task 11)이 읽는 오늘 상태
#[derive(Debug, Clone, Default, Serialize)]
pub struct RuntimeView {
    /// 실행 중인 KIS 클라이언트의 모드. 런타임이 시작되지 않았으면 None.
    pub mode: Option<TradingMode>,
    pub plan: Option<DayPlan>,
    pub status: String,
    pub unrealized_pct: Option<f64>,
    pub last_error: Option<String>,
}

/// Task 11이 `app.manage`로 꺼내 쓴다. `stop`에 보내면 오늘 중지다.
#[derive(Clone)]
pub struct RuntimeHandle {
    pub view: Arc<Mutex<RuntimeView>>,
    pub stop: mpsc::UnboundedSender<()>,
}

fn at(date: NaiveDate, t: NaiveTime) -> DateTime<FixedOffset> {
    date.and_time(t).and_local_timezone(kst()).single().expect("fixed offset")
}

/// 일일 루프. 날마다 설정을 다시 읽고 `run_day`를 실제 시계로 돌린다.
pub async fn run<B: Broker>(app: AppHandle, broker: B, mode: TradingMode, view: Arc<Mutex<RuntimeView>>, mut stop: mpsc::UnboundedReceiver<()>) {
    let dir = storage::data_dir();
    let notify = |msg: &str| {
        log::warn!("notify: {msg}");
        if let Err(e) = app.notification().builder().title("Stock Daytrader").body(msg).show() {
            log::error!("notification failed: {e}");
        }
    };
    loop {
        view.lock().unwrap().last_error = None;
        let now = now_kst();
        let mut date = now.date_naive();
        let parsed = config::load_settings(&dir).and_then(|s| {
            let times = (parse_hm(&s.times.plan)?, parse_hm(&s.times.day_close)?);
            Ok((s, times))
        });
        match parsed {
            Err(e) => {
                // 설정을 못 읽으면 오늘은 거래하지 않는다.
                notify(&format!("설정을 읽지 못해 오늘은 쉽니다: {e:#}"));
                view.lock().unwrap().last_error = Some(format!("{e:#}"));
            }
            Ok((settings, (plan, day_close))) if now.time() < day_close => {
                // 주문은 시작할 때 만든 클라이언트 모드로 나가므로 기록·월 기준도 그 모드로 한다.
                let settings = Settings { mode, ..settings };
                sleep_until(at(date, awake_from()), now_kst, WALL_STEP, None).await;
                date = now_kst().date_naive(); // 잠자기로 날을 넘겼을 수 있다
                while stop.try_recv().is_ok() {} // 장 시작 전 눌린 중지는 버린다
                let caffeinate = std::process::Command::new("caffeinate")
                    .args(["-i", "-w", &std::process::id().to_string()])
                    .spawn()
                    .map_err(|e| log::warn!("caffeinate spawn failed: {e}"))
                    .ok();
                let ticks = day_ticks(now_kst().time(), plan, day_close);
                if let Err(e) = run_day(&broker, &settings, &dir, date, ticks.into_iter(), true, &mut stop, &view, &notify).await {
                    notify(&format!("런타임 오류: {e:#}"));
                    view.lock().unwrap().last_error = Some(format!("{e:#}"));
                }
                if let Some(mut c) = caffeinate {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
            Ok(_) => {}
        }
        sleep_until(at(date.succ_opt().expect("date in range"), awake_from()), now_kst, WALL_STEP, None).await;
    }
}

/// 첫 틱은 계획(늦게 켜졌으면 지금), 그 뒤 장 시작부터 day_close까지 매분.
fn day_ticks(now: NaiveTime, plan: NaiveTime, day_close: NaiveTime) -> Vec<NaiveTime> {
    let first = now.max(plan);
    let mut ticks = vec![first];
    let mut m = market_open();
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
    date: NaiveDate,
    ticks: impl Iterator<Item = NaiveTime> + Send,
    realtime: bool,
    stop: &mut mpsc::UnboundedReceiver<()>,
    view: &Mutex<RuntimeView>,
    notify: &N,
) -> anyhow::Result<()> {
    let times = DayTimes::from(&settings.times)?;
    let plan_time = parse_hm(&settings.times.plan)?;
    let day_close = parse_hm(&settings.times.day_close)?;
    let mut ticks = ticks;
    let Some(first) = ticks.next() else { return Ok(()) };
    if wait(date, first, realtime, stop).await {
        mark_stopped(dir, date, notify); // 계획 전에 누른 중지는 오늘 쉼으로 반영된다
    }

    // 휴장일에는 잔고를 읽지 않는다(주말 잔고 조회 오류 알림 방지).
    let trading_day = broker.is_trading_day(date).await;
    // 잔고를 모르면 이월분을 놓치고 같은 종목을 더 살 수 있으므로 신규 진입은 쉬고, 틱마다 다시 읽는다.
    let positions = match trading_day {
        Ok(false) => Ok(vec![]),
        _ => broker.positions().await.map_err(|e| notify(&format!("잔고를 읽지 못해 오늘은 신규 진입 없이 잔고를 다시 조회합니다: {e:#}"))),
    };
    let positions_ok = positions.is_ok();
    let carry = positions.ok().and_then(|p| pick_carry(p, settings, notify));

    // 잔고를 모르면 이월분이 있을 수 있다고 보고 정리할 기회를 남긴다.
    let mode = startup_mode(first, carry.is_some() || !positions_ok, &times, plan_time);
    if mode == StartupMode::Idle {
        return Ok(());
    }

    let deadline = at(date, parse_hm(&settings.times.judge_deadline)?);
    let judgments = load_judgments(dir, date, deadline);
    log::info!("판단 수집: {}개 [{}]", judgments.len(), judgments.iter().map(|j| j.model_id.as_str()).collect::<Vec<_>>().join(", "));
    let decision = match &trading_day {
        Ok(false) => Decision::Rest { reason: RestReason::NotTradingDay },
        Err(e) => {
            notify(&format!("휴장일을 확인하지 못해 오늘은 쉽니다: {e:#}"));
            Decision::Rest { reason: RestReason::DataError }
        }
        Ok(true) if !positions_ok => Decision::Rest { reason: RestReason::DataError },
        Ok(true) if mode == StartupMode::ExitOnly => Decision::Rest { reason: RestReason::StartedLate },
        Ok(true) => plan_decision(broker, settings, dir, date, &judgments, notify).await,
    };
    let instrument = match &decision {
        Decision::Trade { regime: Regime::Up, .. } => Some(settings.mapping.up.clone()),
        Decision::Trade { regime: Regime::Down, .. } => Some(settings.mapping.down.clone()),
        Decision::Trade { regime: Regime::Sideways, .. } => Some(settings.mapping.sideways.clone()),
        Decision::Rest { .. } => None,
    };
    let plan = DayPlan { date, decision, instrument, budget_krw: settings.daily_budget_krw };
    notify(&plan_message(&plan));
    view.lock().unwrap().plan = Some(plan.clone());

    let mut session = DaySession::new(plan.clone(), settings.risk.clone(), times.clone(), mode == StartupMode::ExitOnly);
    if let Some(p) = &carry {
        session.adopt_holding(&p.code, Holding { entry_price: p.avg_price, qty: p.qty });
    }
    // 이월분만 있는 쉬는 날에도 그 종목 분봉을 넣어야 세션이 팔 수 있다.
    let feed_code = plan.instrument.as_ref().map(|i| i.code.clone()).or_else(|| carry.as_ref().map(|p| p.code.clone()));
    let mut day = DayRun {
        broker,
        settings,
        dir,
        date,
        view,
        notify,
        times,
        judgments,
        carryover: carry.is_some(),
        session,
        feed_code,
        bars: BTreeMap::new(),
        index: BTreeMap::new(),
        fed_until: None,
        applied: None,
        pending: None,
        sell_failures: 0,
        positions_unknown: !positions_ok,
    };
    if matches!(trading_day, Ok(false)) {
        // 휴장일은 일지만 남기고 컨텍스트는 갱신하지 않는다.
        journal::save_day(dir, &day.record()).map_err(|e| notify(&format!("일지 저장 실패: {e:#}"))).ok();
        return Ok(());
    }
    day.applied = day.fills_baseline().await;

    for t in ticks {
        while wait(date, t, realtime, stop).await {
            day.user_stop().await;
        }
        if t >= day_close {
            break;
        }
        if t >= market_open() {
            day.tick(t).await;
        }
    }
    day.finish(at(date, day_close)).await;
    Ok(())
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
    let saved = config::load_state(dir).and_then(|mut st| {
        st.stopped_on = Some(date);
        config::save_state(dir, &st)
    });
    if let Err(e) = saved {
        notify(&format!("중지 상태 저장 실패: {e:#}"));
    }
}

/// `target`(KST 벽시계)까지 기다린다. 기다리는 중 중지 요청이 오면 true.
async fn sleep_until<F: Fn() -> DateTime<FixedOffset>>(
    target: DateTime<FixedOffset>,
    now: F,
    step: std::time::Duration,
    mut stop: Option<&mut mpsc::UnboundedReceiver<()>>,
) -> bool {
    // tokio 타이머는 잠자기 중 멈추는 단조 시계라 짧게 나눠 자고 매번 벽시계를 다시 읽는다.
    loop {
        let left = (target - now()).to_std().unwrap_or_default();
        if left.is_zero() {
            return false;
        }
        let nap = tokio::time::sleep(left.min(step));
        match stop.as_mut() {
            Some(rx) => tokio::select! {
                Some(()) = rx.recv() => return true,
                _ = nap => {}
            },
            None => nap.await,
        }
    }
}

/// 실제 시계면 `t`까지 기다린다. 기다리는 중 중지 요청이 오면 true.
async fn wait(date: NaiveDate, t: NaiveTime, realtime: bool, stop: &mut mpsc::UnboundedReceiver<()>) -> bool {
    if !realtime {
        return stop.try_recv().is_ok();
    }
    sleep_until(at(date, t), now_kst, WALL_STEP, Some(stop)).await
}

async fn plan_decision<B: Broker, N: Fn(&str) + Sync>(
    broker: &B,
    s: &Settings,
    dir: &Path,
    date: NaiveDate,
    judgments: &[Judgment],
    notify: &N,
) -> Decision {
    let rest = |reason| Decision::Rest { reason };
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
    if state.halted {
        return rest(RestReason::Halted);
    }
    let value = match broker.account_value_krw().await {
        Ok(v) => v,
        Err(e) => {
            notify(&format!("계좌 평가액을 읽지 못해 오늘은 쉽니다: {e:#}"));
            return rest(RestReason::DataError);
        }
    };
    let month = format!("{:04}-{:02}", date.year(), date.month());
    match &state.monthly_baseline {
        Some(b) if b.month == month && b.mode == s.mode => {
            if monthly_halt(b.value_krw, value, &s.risk) {
                state.halted = true;
                if let Err(e) = config::save_state(dir, &state) {
                    notify(&format!("정지 상태 저장 실패: {e:#}"));
                }
                notify("월 누적 손실 한도에 닿아 자동매매를 정지했습니다. 설정에서 다시 켜야 재개합니다");
                return rest(RestReason::Halted);
            }
        }
        _ => {
            state.monthly_baseline = Some(MonthlyBaseline { month, value_krw: value, mode: s.mode });
            if let Err(e) = config::save_state(dir, &state) {
                notify(&format!("월초 기준 저장 실패로 오늘은 쉽니다: {e:#}"));
                return rest(RestReason::DataError);
            }
        }
    }
    if s.daily_budget_krw == 0 {
        return rest(RestReason::NoBudget);
    }
    let history = match journal::load_all(dir) {
        Ok(h) => h,
        Err(e) => {
            notify(&format!("일지를 읽지 못해 오늘은 쉽니다: {e:#}"));
            return rest(RestReason::DataError);
        }
    };
    let scores = rolling_scores(&journal::to_scored(&history), s.vote.window_days);
    decide(judgments, &scores, &s.vote)
}

fn plan_message(p: &DayPlan) -> String {
    match (&p.decision, &p.instrument) {
        (Decision::Trade { regime, share, voters }, Some(i)) => format!(
            "오늘 계획: {regime:?} (득표 {:.0}%, {}) → {} {:?}, 투입금 {}원",
            share * 100.0,
            voters.join("·"),
            i.code,
            i.strategy,
            p.budget_krw
        ),
        (Decision::Rest { reason }, _) => format!("오늘은 쉽니다: {reason:?}"),
        (d, None) => format!("오늘 계획: {d:?}"),
    }
}

struct Pending {
    action: Action,
    /// 결과를 모르는 주문은 번호도 모른다.
    order_id: Option<String>,
    filled: u64,
    ticks: u32,
}

struct DayRun<'a, B, N> {
    broker: &'a B,
    settings: &'a Settings,
    dir: &'a Path,
    date: NaiveDate,
    view: &'a Mutex<RuntimeView>,
    notify: &'a N,
    times: DayTimes,
    judgments: Vec<Judgment>,
    carryover: bool,
    session: DaySession,
    feed_code: Option<String>,
    bars: BTreeMap<NaiveTime, Bar>,
    index: BTreeMap<NaiveTime, Bar>,
    fed_until: Option<NaiveTime>,
    /// (방향, 종목) → 세션에 넣은 (누적 수량, 누적 금액). None이면 기준을 아직 못 잡았다.
    applied: Option<BTreeMap<(Side, String), (u64, f64)>>,
    pending: Option<Pending>,
    sell_failures: u32,
    /// 시작 때 잔고 조회가 실패했으면 성공할 때까지 틱마다 다시 읽는다.
    positions_unknown: bool,
}

fn totals(fills: &[Fill]) -> BTreeMap<(Side, String), (u64, f64, NaiveTime)> {
    let mut m: BTreeMap<(Side, String), (u64, f64, NaiveTime)> = BTreeMap::new();
    for f in fills {
        let e = m.entry((f.side, f.code.clone())).or_insert((0, 0.0, f.time));
        e.0 += f.qty;
        e.1 += f.price * f.qty as f64;
        e.2 = e.2.max(f.time);
    }
    m
}

impl<B: Broker, N: Fn(&str) + Sync> DayRun<'_, B, N> {
    fn error(&self, msg: String) {
        log::error!("{msg}");
        self.view.lock().unwrap().last_error = Some(msg);
    }

    /// 시작 전에 이미 있던 오늘 체결은 세션에 넣지 않는다(재시작 대비).
    async fn fills_baseline(&mut self) -> Option<BTreeMap<(Side, String), (u64, f64)>> {
        match self.broker.today_fills().await {
            Ok(f) => Some(totals(&f).into_iter().map(|(k, (q, a, _))| (k, (q, a))).collect()),
            Err(e) => {
                self.error(format!("체결 기준 조회 실패: {e:#}"));
                None
            }
        }
    }

    /// 체결 누적을 대조해 늘어난 만큼만 세션에 넣는다. 주문별·체결별 응답 모두 같은 결과다.
    async fn reconcile(&mut self) {
        let fills = match self.broker.today_fills().await {
            Ok(f) => f,
            Err(e) => return self.error(format!("체결 조회 실패: {e:#}")),
        };
        let Some(applied) = self.applied.as_mut() else { return };
        for ((side, code), (q, amt, time)) in totals(&fills) {
            let done = applied.entry((side, code.clone())).or_insert((0, 0.0));
            if q <= done.0 {
                continue;
            }
            let dq = q - done.0;
            let fill = Fill { side, code, qty: dq, price: (amt - done.1) / dq as f64, time };
            *done = (q, amt);
            if let Some(p) = self.pending.as_mut() {
                let (s, c) = match &p.action {
                    Action::Buy { code, .. } => (Side::Buy, code),
                    Action::Sell { code, .. } => (Side::Sell, code),
                };
                if s == fill.side && *c == fill.code {
                    p.filled += dq;
                }
            }
            log::info!("fill {fill:?}");
            if !self.session.on_fill(&fill) {
                (self.notify)(&format!("계획에 없는 체결을 반영하지 않았습니다. 직접 확인하세요: {:?} {} {}주", fill.side, fill.code, fill.qty));
            }
        }
    }

    /// 전량 체결이면 풀고, pending_ticks 틱이 지나도 남으면 취소 후 실패 처리한다.
    async fn check_pending(&mut self) {
        let Some(p) = self.pending.as_mut() else { return };
        let qty = match &p.action {
            Action::Buy { qty, .. } | Action::Sell { qty, .. } => *qty,
        };
        if p.filled >= qty {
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
    /// 매도는 다시 내도 이전 주문이 살아 있으면 매도가능수량 초과로 거부된다.
    async fn cancel_and_fail(&mut self, p: Pending, why: &str) {
        let cancelled = match &p.order_id {
            Some(id) => self.broker.cancel_order(id).await.map_err(|e| log::warn!("cancel {id} failed: {e:#}")).is_ok(),
            None => false,
        };
        if !cancelled && matches!(p.action, Action::Buy { .. }) {
            self.session.block_entries();
            if p.order_id.is_some() {
                (self.notify)("매수 주문 취소에 실패해 오늘은 더 진입하지 않습니다");
            } // 번호 없는(결과 불명) 매수는 order_unknown에서 이미 알렸다
        }
        self.order_failed(&p.action, why);
    }

    /// 전송 오류·타임아웃 등으로 접수 여부를 모른다. 대기로 두고 체결 조회로 맞춘다.
    fn order_unknown(&mut self, a: Action, why: &str) {
        self.error(format!("주문 결과 불명 {a:?}: {why}"));
        if matches!(a, Action::Buy { .. }) {
            self.session.block_entries();
            (self.notify)(&format!("매수 결과를 알 수 없어 오늘은 더 진입하지 않습니다: {why}"));
        }
        self.pending = Some(Pending { action: a, order_id: None, filled: 0, ticks: 0 });
    }

    fn order_failed(&mut self, a: &Action, why: &str) {
        self.error(format!("주문 실패 {a:?}: {why}"));
        self.session.on_order_failed(a);
        match a {
            Action::Buy { code, qty } => (self.notify)(&format!("매수 실패 {code} {qty}주: {why}")),
            Action::Sell { code, qty, .. } => {
                self.sell_failures += 1;
                if self.sell_failures.is_multiple_of(self.settings.sell_fail_alert) {
                    (self.notify)(&format!("매도 {}회 연속 실패 {code} {qty}주, 계속 재시도합니다: {why}", self.sell_failures));
                }
            }
        }
    }

    async fn execute(&mut self, actions: Vec<Action>) {
        for a in actions {
            let res = match &a {
                Action::Buy { code, qty } => self.broker.market_buy(code, *qty).await,
                Action::Sell { code, qty, .. } => self.broker.market_sell(code, *qty).await,
            };
            match res {
                Ok(order_id) => self.pending = Some(Pending { action: a, order_id: Some(order_id), filled: 0, ticks: 0 }),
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
            Err(e) => return self.error(format!("잔고 재조회 실패: {e:#}")),
        };
        self.positions_unknown = false;
        let Some(p) = pick_carry(positions, self.settings, self.notify) else { return };
        (self.notify)(&format!("잔고를 다시 읽었습니다. 이월분 {} {}주를 정리합니다", p.code, p.qty));
        self.session.adopt_holding(&p.code, Holding { entry_price: p.avg_price, qty: p.qty });
        self.carryover = true;
        self.feed_code.get_or_insert(p.code);
    }

    async fn tick(&mut self, now: NaiveTime) {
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

        match self.broker.index_minute_bars().await {
            Ok(bars) => self.index.extend(bars.into_iter().map(|b| (b.time, b))),
            Err(e) => self.error(format!("지수 분봉 조회 실패(판단 틀림 검사 생략): {e:#}")),
        }
        if let Some(code) = self.feed_code.clone() {
            match self.broker.minute_bars(&code).await {
                Ok(bars) => self.bars.extend(bars.into_iter().map(|b| (b.time, b))),
                Err(e) => self.error(format!("{code} 분봉 조회 실패: {e:#}")),
            }
        }
        let from = self.fed_until.map_or(Bound::Unbounded, Bound::Excluded);
        let mut new: Vec<Bar> = self.bars.range((from, Bound::Included(now))).map(|(_, b)| b.clone()).collect();
        // 동시호가나 조회 실패로 새 봉이 없어도 강제 정리·매도 재시도는 매 틱 돌아야 한다.
        if new.is_empty() && now >= self.times.force_close {
            if let Some(last) = self.bars.values().next_back() {
                let c = last.close;
                new.push(Bar { time: now, open: c, high: c, low: c, close: c, volume: 0 });
            }
        }
        let index_open = self.index_open();
        let index_last = self.index.values().next_back().map_or(0.0, |b| b.close);
        for bar in new {
            self.fed_until = Some(bar.time);
            let actions = self.session.on_bar(&bar, index_open, index_last);
            self.execute(actions).await;
        }
        self.update_view();
    }

    async fn user_stop(&mut self) {
        mark_stopped(self.dir, self.date, self.notify);
        self.reconcile().await;
        if let Some(p) = self.pending.take() {
            self.cancel_and_fail(p, "오늘 중지로 취소").await;
        }
        let actions = self.session.user_stop();
        self.execute(actions).await;
        self.update_view();
    }

    fn update_view(&self) {
        let last = self.bars.values().next_back().map(|b| b.close);
        let mut v = self.view.lock().unwrap();
        (v.status, v.unrealized_pct) = match (self.session.holding(), self.session.ended()) {
            (Some((code, h)), _) => ("보유 중".into(), last.filter(|_| Some(code) == self.feed_code.as_deref()).map(|p| (p / h.entry_price - 1.0) * 100.0)),
            (None, Some(r)) => (format!("종료({r:?})"), None),
            (None, None) if matches!(self.session.plan().decision, Decision::Rest { .. }) => ("쉼".into(), None),
            (None, None) => ("대기".into(), None),
        };
    }

    fn record(&self) -> journal::DayRecord {
        let index_open = Some(self.index_open()).filter(|o| *o > 0.0);
        let index_close = self.index.values().next_back().map(|b| b.close);
        journal::DayRecord {
            date: self.date,
            judgments: self.judgments.clone(),
            plan: self.session.plan().clone(),
            fills: self.session.fills().to_vec(),
            exit_reason: self.session.ended(),
            realized_pnl_krw: self.session.realized_pnl(),
            carryover_pnl_krw: self.session.carryover_pnl(),
            index_open,
            index_close,
            actual_regime: index_open.zip(index_close).map(|(o, c)| actual_regime(o, c, self.settings.scoring.regime_threshold_pct)),
            carryover: self.carryover,
            mode: self.settings.mode,
        }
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
        let mut saves = vec![("kospi200".to_string(), &self.index)];
        if let Some(code) = &self.feed_code {
            saves.push((code.clone(), &self.bars));
        }
        for (name, bars) in saves.into_iter().filter(|(_, b)| !b.is_empty()) {
            let v: Vec<&Bar> = bars.values().collect();
            if let Err(e) = storage::write_json_atomic(&day_dir.join(format!("{name}.json")), &v) {
                log::warn!("bars {name} save failed: {e:#}");
            }
        }
        if let Err(e) = journal::save_day(self.dir, &self.record()) {
            return (self.notify)(&format!("일지 저장 실패: {e:#}"));
        }
        let written = journal::load_all(self.dir).and_then(|h| {
            context::write_latest(self.dir, &context::build(&h, &self.settings.context, self.settings.vote.window_days, now))
        });
        if let Err(e) = written {
            (self.notify)(&format!("컨텍스트 파일 갱신 실패: {e:#}"));
        }
        self.update_view();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::fake::FakeBroker;
    use crate::broker::Side;
    use crate::journal::tests::judgment;
    use crate::journal::DayRecord;
    use crate::judgment::Regime;
    use crate::risk::ExitReason;
    use crate::storage::{read_json, write_json_atomic};
    use crate::strategy::Bar;
    use crate::vote::{Decision, RestReason};

    fn t(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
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
    }

    impl Day {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            for m in ["a", "b"] {
                let p = dir.path().join(format!("judgments/{}/{m}.json", date()));
                write_json_atomic(&p, &judgment(date(), m, Regime::Up)).unwrap();
            }
            let settings = Settings { daily_budget_krw: 1_000_000, ..Settings::default() };
            Day { dir, broker: FakeBroker::new(flat(10_000.0), flat(1000.0), 10_000_000.0), settings, notes: Mutex::new(vec![]) }
        }

        fn run(&self) {
            let (_tx, mut rx) = mpsc::unbounded_channel();
            let view = Mutex::new(RuntimeView::default());
            let notify = |m: &str| self.notes.lock().unwrap().push(m.to_string());
            let ticks = day_ticks().into_iter().inspect(|n| *self.broker.now.lock().unwrap() = Some(*n));
            let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
            rt.block_on(run_day(&self.broker, &self.settings, self.dir.path(), date(), ticks, false, &mut rx, &view, &notify))
                .unwrap();
        }

        fn record(&self) -> DayRecord {
            read_json(&self.dir.path().join(format!("journal/{}.json", date()))).unwrap().unwrap()
        }

        fn context_written(&self) -> bool {
            self.dir.path().join("context/latest.json").exists()
        }
    }

    #[test]
    fn runtime_day_with_fake_broker() {
        let day = Day::new();
        day.run();
        let fills = day.broker.fills.lock().unwrap().clone();
        assert_eq!(fills.iter().map(|f| (f.side, f.qty, f.time)).collect::<Vec<_>>(), [(Side::Buy, 100, t(9, 5)), (Side::Sell, 100, t(15, 15))]);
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
        let target = at(date(), t(8, 30));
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
        assert!(!rt.block_on(sleep_until(target, now, std::time::Duration::from_millis(5), None)));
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
        b.positions.lock().unwrap().push(crate::broker::Position { code: "122630".into(), qty: 10, avg_price: 9_000.0 });
        b
    }

    #[test]
    fn positions_error_is_retried_and_carryover_sold() {
        let mut day = Day::new();
        day.broker = carry_broker();
        day.broker.fail_next_positions.store(2, std::sync::atomic::Ordering::SeqCst); // 시작 + 첫 틱
        day.run();
        let fills: Vec<(Side, u64)> = day.broker.fills.lock().unwrap().iter().map(|f| (f.side, f.qty)).collect();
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

    fn save_baseline(day: &Day, value_krw: f64, mode: crate::config::TradingMode) {
        let st = config::RuntimeState { monthly_baseline: Some(MonthlyBaseline { month: "2026-12".into(), value_krw, mode }), ..Default::default() };
        config::save_state(day.dir.path(), &st).unwrap();
    }

    #[test]
    fn monthly_baseline_is_per_mode() {
        let mut day = Day::new();
        day.settings.mode = crate::config::TradingMode::Live;
        save_baseline(&day, 20_000_000.0, crate::config::TradingMode::Paper); // 같은 모드였다면 -50%로 정지
        day.run();
        assert!(!day.broker.fills.lock().unwrap().is_empty(), "다른 모드의 기준으로 정지하지 않는다");
        let b = config::load_state(day.dir.path()).unwrap().monthly_baseline.unwrap();
        assert_eq!((b.mode, b.value_krw), (crate::config::TradingMode::Live, 10_000_000.0));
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
