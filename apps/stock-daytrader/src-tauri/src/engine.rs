use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use anyhow::Context;
use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_notification::NotificationExt;
use tokio::sync::{mpsc, oneshot};

use crate::config::{self, BrokerKind, Market, TradingMode};
use crate::broker::Broker;
use crate::events::Level;
use crate::kis::{KisClient, Keychain};
use crate::toss::{self, IndexSource, OrderStyle, TossAuth, TossClient};
use crate::runtime::{self, ContextWrite, Request, RuntimeView};
use crate::storage::{data_dir, engine_dir, engine_dir_in, market_dir_in};

/// 엔진 하나 = 시장 × 모드
pub type EngineKey = (Market, TradingMode);

tokio::task_local! {
    /// 엔진 태스크 안에서 찍히는 로그의 접두어
    static ENGINE: &'static str;
}

pub fn prefix((market, mode): EngineKey) -> &'static str {
    match (market, mode) {
        (Market::Kr, TradingMode::Paper) => "[모의]",
        (Market::Kr, TradingMode::Live) => "[실전]",
        (Market::Us, TradingMode::Paper) => "[미장 모의]",
        (Market::Us, TradingMode::Live) => "[미장 실전]",
        (Market::Btc, TradingMode::Paper) => "[비트코인 모의]",
        (Market::Btc, TradingMode::Live) => "[비트코인]",
        (Market::BtcUs, TradingMode::Paper) => "[비트코인 ETF 모의]",
        (Market::BtcUs, TradingMode::Live) => "[비트코인 ETF]",
    }
}

/// 로그 포매터가 붙일 접두어. 엔진 태스크 밖이면 빈 문자열.
pub fn log_prefix() -> &'static str {
    ENGINE.try_with(|p| *p).unwrap_or("")
}

/// 엔진 알림. 본문과 로그 모두 `[모의]`/`[실전]`으로 시작한다.
pub fn notify(app: &AppHandle, key: EngineKey, msg: &str) {
    notify_with_slack(app, key, msg, msg);
}

pub(crate) fn notify_with_slack(app: &AppHandle, key: EngineKey, msg: &str, slack_msg: &str) {
    ENGINE.sync_scope(prefix(key), || {
        log::warn!("notify: {msg}");
        runtime::record_event(&engine_dir(key.0, key.1), Level::Info, "Trading Engine", "알림", Some(msg.into()));
    });
    slack(key, slack_msg);
    let body = format!("{} {msg}", prefix(key));
    if let Err(e) = app.notification().builder().title("Stock Daytrader").body(body).show() {
        log::error!("notification failed: {e}");
    }
}

/// 실전 엔진 알림만 Slack으로 보낸다.
pub fn slack(key: EngineKey, msg: &str) {
    if key.1 == TradingMode::Live {
        crate::slack::send(crate::slack::market_message(key.0, msg));
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum EngineStatus {
    Off,
    Starting,
    Running,
    /// 장중 끄기로 보유분을 정리하는 중
    Stopping,
    Failed(String),
}

#[derive(Clone)]
pub struct EngineHandle {
    pub view: Arc<Mutex<RuntimeView>>,
    pub requests: mpsc::UnboundedSender<Request>,
    pub status: EngineStatus,
}

#[derive(Default)]
pub struct EngineManager {
    pub handles: HashMap<EngineKey, EngineHandle>,
    /// 모드별 KIS 클라이언트. 같은 앱 키를 쓰는 국장·미장 엔진이 토큰 캐시와 호출 간격을 같이 쓴다.
    /// 쓰는 엔진이 모두 끝나면 사라지고, 다음 시작 때 키체인에서 다시 만든다.
    pub kis: HashMap<TradingMode, Weak<KisClient>>,
    /// 토스 인증. 클라이언트당 토큰이 하나라 국장·미장 토스 엔진이 같이 쓴다.
    pub toss: Option<Weak<TossAuth>>,
}

/// `app.manage`로 두는 공유 관리자
pub type Shared = Arc<Mutex<EngineManager>>;

impl EngineManager {
    pub fn status(&self, key: EngineKey) -> EngineStatus {
        self.handles.get(&key).map_or(EngineStatus::Off, |h| h.status.clone())
    }

    /// 같은 시장에서 실행 중인 엔진 중 실전 우선. 컨텍스트 파일은 시장마다 기준 엔진만 쓴다.
    pub fn is_base(&self, (market, mode): EngineKey) -> bool {
        let running = |m| self.status((market, m)) == EngineStatus::Running;
        running(mode) && (mode == TradingMode::Live || !running(TradingMode::Live))
    }

    /// 컨텍스트 파일 작성자. latest.json은 기준 엔진이, midday.json은 쓸 자격이 있는 실행 중 엔진 중 실전 우선으로 쓴다.
    /// 정오 파일은 자격(정오 재판단 대상)이 있는 엔진만 묻는다. 상대 자격은 그 엔진 화면 상태로 본다.
    pub fn may_write(&self, (market, mode): EngineKey, kind: ContextWrite) -> bool {
        match kind {
            ContextWrite::Latest => self.is_base((market, mode)),
            ContextWrite::Midday => {
                let running = |m| self.status((market, m)) == EngineStatus::Running;
                let live_writes = || running(TradingMode::Live) && self.handles[&(market, TradingMode::Live)].view.lock().unwrap().midday_eligible;
                running(mode) && (mode == TradingMode::Live || !live_writes())
            }
        }
    }

    pub fn handle(&self, key: EngineKey) -> Option<EngineHandle> {
        self.handles.get(&key).cloned()
    }

    /// 그 엔진에만 요청을 보낸다.
    pub fn send(&self, key: EngineKey, r: Request) -> Result<(), String> {
        let not_running = || "자동매매가 실행 중이 아닙니다".to_string();
        self.handles.get(&key).ok_or_else(not_running)?.requests.send(r).map_err(|_| not_running())
    }
}

/// `launch`가 브로커를 만들고 연결을 확인한 뒤 런타임 future를 돌려준다. 실패하면 그 엔진만 `Failed`로 둔다.
pub async fn start<F, L, Fut>(shared: &Shared, key: EngineKey, launch: F) -> Result<(), String>
where
    F: FnOnce(Arc<Mutex<RuntimeView>>, mpsc::UnboundedReceiver<Request>) -> L,
    L: Future<Output = anyhow::Result<Fut>>,
    Fut: Future<Output = ()> + Send + 'static,
{
    let (tx, rx) = mpsc::unbounded_channel();
    let view = Arc::new(Mutex::new(RuntimeView { mode: Some(key.1), ..Default::default() }));
    {
        let mut m = shared.lock().unwrap();
        match m.status(key) {
            EngineStatus::Running | EngineStatus::Starting => return Ok(()),
            EngineStatus::Stopping => return Err("보유분을 정리하며 끄는 중입니다. 끝난 뒤 다시 켜세요".into()),
            EngineStatus::Off | EngineStatus::Failed(_) => {}
        }
        m.handles.insert(key, EngineHandle { view: view.clone(), requests: tx, status: EngineStatus::Starting });
    }
    let set = |status| {
        if let Some(h) = shared.lock().unwrap().handles.get_mut(&key) {
            h.status = status;
        }
    };
    let fut = match launch(view.clone(), rx).await {
        Ok(f) => f,
        Err(e) => {
            let msg = format!("{e:#}");
            view.lock().unwrap().last_error = Some(format!("자동매매 시작 안 됨: {msg}"));
            set(EngineStatus::Failed(msg.clone()));
            return Err(msg);
        }
    };
    {
        // 시작하는 사이 끄기가 들어왔으면 Stopping을 덮지 않는다.
        let mut m = shared.lock().unwrap();
        if let Some(h) = m.handles.get_mut(&key).filter(|h| h.status == EngineStatus::Starting) {
            h.status = EngineStatus::Running;
        }
    }
    let shared = shared.clone();
    tauri::async_runtime::spawn(async move {
        // 패닉도 상태에 드러나게 한 겹 더 띄운다.
        let end = match tauri::async_runtime::spawn(fut).await {
            Ok(()) => EngineStatus::Off,
            Err(e) => EngineStatus::Failed(format!("엔진이 비정상 종료됨: {e}")),
        };
        log::warn!("{} 엔진 종료: {end:?}", prefix(key));
        if let Some(h) = shared.lock().unwrap().handles.get_mut(&key) {
            h.status = end;
        }
    });
    Ok(())
}

fn persist_enabled(dir: &Path, (market, mode): EngineKey, enabled: bool) -> Result<(), String> {
    let saved = config::load_settings(dir).and_then(|mut s| {
        s.engines_mut(market).get_mut(mode).enabled = enabled;
        config::save_settings(dir, &s)
    });
    saved.map_err(|e| format!("설정을 저장하지 못했습니다(앱을 다시 켜면 이전 상태로 돌아갑니다): {e:#}"))
}

/// 오늘 이미 돌았던 엔진(오늘 일지나 오늘 중지 기록이 있음)인지. 다시 켜면 늦은 시작으로 오늘 기록을 흔든다.
fn ran_today(edir: &Path, today: chrono::NaiveDate) -> bool {
    edir.join("journal").join(format!("{today}.json")).exists() || config::load_state(edir).is_ok_and(|st| st.stopped_on == Some(today))
}

/// 켜기는 시작에 성공해 Running일 때만, 끄기는 바로 settings.json에 반영한다. 끌 때 남은 보유분 경고를 돌려준다.
/// `dir`은 설정 폴더이고 엔진 폴더는 그 아래 모드별 폴더다.
/// `now`는 그 시장 현지 현재 시각(테스트에서 주입).
#[allow(clippy::too_many_arguments)]
pub async fn set_enabled<F, L, Fut>(
    shared: &Shared,
    dir: &Path,
    key: EngineKey,
    enabled: bool,
    confirmed: bool,
    now: chrono::DateTime<chrono::FixedOffset>,
    launch: F,
) -> Result<Option<String>, String>
where
    F: FnOnce(Arc<Mutex<RuntimeView>>, mpsc::UnboundedReceiver<Request>) -> L,
    L: Future<Output = anyhow::Result<Fut>>,
    Fut: Future<Output = ()> + Send + 'static,
{
    if enabled {
        let (market, mode) = key;
        if mode == TradingMode::Live && !confirmed {
            return Err("확인 필요".into());
        }
        let status = shared.lock().unwrap().status(key);
        // 장 마감 뒤에 시작한 실행은 오늘 마감 처리를 하지 않으므로 오늘 기록을 덮지 않는다. 마감 시각을 모르면 막는 쪽으로 본다.
        let before_close = config::load_settings(dir).ok().and_then(|s| crate::clock::parse_hm(&s.for_market(market).times.day_close).ok()).is_none_or(|close| now.time() < close);
        if before_close && !matches!(status, EngineStatus::Running | EngineStatus::Starting) && ran_today(&engine_dir_in(dir, market, mode), now.date_naive()) {
            return Err("오늘 이미 중지된 엔진입니다. 다음 거래일부터 다시 켤 수 있습니다".into());
        }
        start(shared, key, launch).await?;
        // 시작하는 사이 끄기가 들어왔으면(Stopping) 켜짐을 저장하지 않는다.
        if shared.lock().unwrap().status(key) != EngineStatus::Running {
            return Ok(None);
        }
        return Ok(persist_enabled(dir, key, true).err());
    }
    // 저장이 실패해도 끄기는 진행한다(실제 주문을 멈추는 쪽이 우선).
    let saved = persist_enabled(dir, key, false).err();
    let requests = {
        let mut m = shared.lock().unwrap();
        match m.handles.get_mut(&key) {
            Some(h) if matches!(h.status, EngineStatus::Running | EngineStatus::Starting) => {
                h.status = EngineStatus::Stopping;
                Some(h.requests.clone())
            }
            _ => None,
        }
    };
    let mut warning = None;
    if let Some(tx) = requests {
        let (reply, answer) = oneshot::channel();
        if tx.send(Request::Shutdown(reply)).is_ok() {
            warning = answer.await.unwrap_or(None);
        }
    }
    let joined: Vec<String> = [saved, warning].into_iter().flatten().collect();
    Ok((!joined.is_empty()).then(|| joined.join("\n")))
}

/// 같은 모드의 실행 중 엔진이 쓰는 KIS 클라이언트를 돌려주고, 없으면 `build`로 만들어 등록한다.
fn shared_client(shared: &Shared, mode: TradingMode, build: impl FnOnce() -> anyhow::Result<KisClient>) -> anyhow::Result<Arc<KisClient>> {
    let mut m = shared.lock().unwrap();
    if let Some(c) = m.kis.get(&mode).and_then(Weak::upgrade) {
        return Ok(c);
    }
    let c = Arc::new(build()?);
    m.kis.insert(mode, Arc::downgrade(&c));
    Ok(c)
}

type EngineRun = std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// 실제 런타임. 국장은 KIS(실전은 설정으로 토스 선택), 미장은 토스다. 키가 없거나 설정을 못 읽거나 인증에 실패하면 알리고 Err.
pub async fn launch(
    app: AppHandle,
    shared: Shared,
    key: EngineKey,
    view: Arc<Mutex<RuntimeView>>,
    rx: mpsc::UnboundedReceiver<Request>,
) -> anyhow::Result<EngineRun> {
    let (market, mode) = key;
    let dir = data_dir();
    let edir = engine_dir(market, mode);
    let fail = |name: &str, e: &anyhow::Error| {
        runtime::record_event(&edir, Level::Error, "Broker API", &format!("{name} 초기 연결 실패"), Some(format!("{e:#}")));
        notify(&app, key, &format!("자동매매가 시작되지 않았습니다(설정 또는 {name} 자격증명 확인): {e:#}"));
    };
    let settings = config::load_settings(&dir).inspect_err(|e| fail("증권사", e))?;
    // 토큰 파일은 모드별 한 곳(국장 엔진 폴더의 kis_token.json)에 둔다.
    let build = |mode| {
        use std::time::Duration;
        KisClient::from_keyring(mode, &engine_dir(Market::Kr, mode), Duration::from_millis(settings.kis_min_interval_ms), settings.kis_rate_limit_retries, Duration::from_millis(settings.kis_rate_limit_backoff_ms))
    };
    if key == (Market::Btc, TradingMode::Paper) {
        // 모의는 업비트 키를 읽지 않는다. 키 없는 클라이언트는 시세만 받고 주문은 가상 장부가 맡는다.
        let quotes = crate::upbit::UpbitClient::new(None, market, edir.clone()).inspect_err(|e| fail("업비트 시세", e))?;
        ENGINE.scope(prefix(key), quotes.check_connection()).await.inspect_err(|e| fail("업비트 시세", e))?;
        let broker = crate::paper_upbit::PaperUpbit::new(quotes, edir.clone(), &settings.btc_paper).inspect_err(|e| fail("가상 장부", e))?;
        return Ok(engine_run(app, shared, key, broker, view, rx, "업비트 시세·가상 체결"));
    }
    if market == Market::Btc {
        let creds = crate::upbit::load_credentials(&Keychain)
            .and_then(|c| c.ok_or_else(|| anyhow::anyhow!("키체인 {}/{} 없음", crate::kis::KEYRING_SERVICE, crate::upbit::UPBIT_ACCOUNT)))
            .inspect_err(|e| fail("업비트", e))?;
        let upbit = crate::upbit::UpbitClient::new(Some(creds), market, edir.clone()).inspect_err(|e| fail("업비트", e))?;
        ENGINE.scope(prefix(key), upbit.check_connection()).await.inspect_err(|e| fail("업비트", e))?;
        return Ok(engine_run(app, shared, key, upbit, view, rx, "업비트"));
    }
    if mode == TradingMode::Paper && matches!(market, Market::Us | Market::BtcUs) {
        let broker = ENGINE.scope(prefix(key), async {
            let auth = shared_toss(&shared)?;
            let quotes = toss::TossQuotes::new(auth, &settings.us);
            quotes.authenticate().await?;
            crate::paper_toss::PaperToss::new(quotes, market, edir.clone(), &settings)
        }).await.inspect_err(|e| fail("토스 시세·가상 장부", e))?;
        return Ok(engine_run(app, shared, key, broker, view, rx, "토스 시세·가상 체결"));
    }
    if mode == TradingMode::Live && (matches!(market, Market::Us | Market::BtcUs) || settings.kr_live_broker == BrokerKind::Toss) {
        // 국장 토스는 KOSPI200 분봉용 KIS 실전 인증도 거친다.
        let name = match market {
            Market::Kr => "토스·KIS 실전",
            Market::BtcUs => "토스·업비트 시세",
            _ => "토스",
        };
        let broker = ENGINE.scope(prefix(key), launch_toss(&shared, &settings, key, &edir, build)).await.inspect_err(|e| fail(name, e))?;
        return Ok(engine_run(app, shared, key, broker, view, rx, "토스"));
    }
    // 업종 분봉조회는 실전 도메인 전용이라 모의 엔진은 실전 키로 비교용 KOSPI200 분봉만 읽는다.
    // 실전 엔진의 호출 대기열을 나눠 쓰지 않게 등록하지 않은 별도 인스턴스로 두고, 토큰 파일만 같이 써 재발급(알림톡)을 피한다.
    let index_source = (mode == TradingMode::Paper)
        .then(|| build(TradingMode::Live))
        .and_then(|r| {
            r.inspect_err(|e| runtime::record_event(&edir, Level::Warn, "Market Data", "실전 키가 없어 KOSPI200 비교용 분봉을 모으지 않습니다", Some(format!("{e:#}"))))
                .ok()
        })
        .map(Arc::new);
    let kis = shared_client(&shared, mode, || build(mode).map(|c| c.with_index_source(index_source))).inspect_err(|e| fail("KIS", e))?;
    ENGINE.scope(prefix(key), kis.check_connection()).await.inspect_err(|e| fail("KIS", e))?;
    Ok(engine_run(app, shared, key, kis, view, rx, "KIS"))
}

/// 국장·미장 엔진이 같이 쓰는 토스 인증을 돌려주고, 없으면 키체인에서 만들어 등록한다.
fn shared_toss(shared: &Shared) -> anyhow::Result<Arc<TossAuth>> {
    let mut m = shared.lock().unwrap();
    if let Some(a) = m.toss.as_ref().and_then(Weak::upgrade) {
        return Ok(a);
    }
    let creds = toss::load_credentials(&Keychain)?.ok_or_else(|| anyhow::anyhow!("키체인 {}/{} 없음", crate::kis::KEYRING_SERVICE, toss::TOSS_ACCOUNT))?;
    let a = Arc::new(TossAuth::new(creds, toss::token_path(&data_dir()))?);
    m.toss = Some(Arc::downgrade(&a));
    Ok(a)
}

/// 토스 브로커(실전). 미장은 QQQ 분봉·지정가, 국장은 KIS 실전 키의 KOSPI200 분봉·시장가다.
async fn launch_toss(shared: &Shared, settings: &config::Settings, key: EngineKey, edir: &Path, build: impl FnOnce(TradingMode) -> anyhow::Result<KisClient>) -> anyhow::Result<TossClient> {
    let us = &settings.us;
    let (index, style) = match key.0 {
        Market::Us => (IndexSource::Symbol(us.index_code.clone()), OrderStyle::Limit(us.limit_offset_pct)),
        Market::BtcUs => (IndexSource::Upbit(crate::upbit::UpbitClient::new(None, Market::BtcUs, edir.to_path_buf())?), OrderStyle::Limit(us.limit_offset_pct)),
        Market::Btc => anyhow::bail!("비트코인 엔진은 업비트로 주문합니다"),
        Market::Kr => {
            let kis = shared_client(shared, TradingMode::Live, || build(TradingMode::Live)).context("KOSPI200 분봉 조회에 한국투자증권 실전 키가 필요합니다")?;
            kis.check_connection().await.context("KOSPI200 분봉 조회용 한국투자증권 실전 인증 실패")?;
            (IndexSource::Kis(kis), OrderStyle::Market)
        }
    };
    let backoff = std::time::Duration::from_millis(us.toss_rate_limit_backoff_ms);
    let broker = TossClient::new(shared_toss(shared)?, key.0, edir.to_path_buf(), index, style, us.toss_rate_limit_retries, backoff)?;
    broker.check_connection().await?;
    Ok(broker)
}

/// 인증을 마친 브로커로 화면 연결 상태를 채우고 엔진 런타임을 만든다.
fn engine_run<B: Broker + 'static>(app: AppHandle, shared: Shared, key: EngineKey, broker: B, view: Arc<Mutex<RuntimeView>>, rx: mpsc::UnboundedReceiver<Request>, broker_name: &str) -> EngineRun {
    let (market, mode) = key;
    let (dir, edir) = (data_dir(), engine_dir(market, mode));
    runtime::record_event(&edir, Level::Info, "Broker API", &format!("{broker_name} 인증 확인"), None);
    {
        let mut view = view.lock().unwrap();
        view.api_latency_ms = broker.api_latency_ms();
        view.broker_ok = view.api_latency_ms.map(|_| true);
    }
    let may_write = move |kind| shared.lock().unwrap().may_write(key, kind);
    let market_dir = market_dir_in(&dir, market);
    Box::pin(ENGINE.scope(prefix(key), runtime::run(app, broker, market, mode, edir, market_dir, dir, view, rx, may_write)))
}

/// 앱 시작 때 enabled인 엔진을 켠다. 실전이 다시 켜지면 반드시 알린다.
pub fn start_enabled(app: &AppHandle, shared: &Shared) {
    let s = match config::load_settings(&data_dir()) {
        Ok(s) => s,
        Err(e) => {
            // 어느 엔진을 켤지 모르므로 모두 켜지 않는다.
            log::error!("engines not started: {e:#}");
            if let Err(n) = app.notification().builder().title("Stock Daytrader").body(format!("자동매매가 시작되지 않았습니다(설정 확인): {e:#}")).show() {
                log::error!("notification failed: {n}");
            }
            return;
        }
    };
    let (app, shared) = (app.clone(), shared.clone());
    tauri::async_runtime::spawn(async move {
        for market in Market::ALL {
            let e = s.for_market(market).engines;
            for (mode, on) in [(TradingMode::Paper, e.paper.enabled), (TradingMode::Live, e.live.enabled)] {
                if !on { continue; }
                let key = (market, mode);
                let (app, shared) = (app.clone(), shared.clone());
                let launch_engine = async move {
                    let started = start(&shared, key, |view, rx| launch(app.clone(), shared.clone(), key, view, rx)).await;
                    if started.is_ok() && mode == TradingMode::Live {
                        notify(&app, key, "앱 재시작으로 실전 엔진이 다시 켜졌습니다");
                    }
                };
                // 달러 모의 인증이나 장부 읽기가 기존 엔진의 시작을 막지 않게 한다.
                if mode == TradingMode::Paper && matches!(market, Market::Us | Market::BtcUs) {
                    tauri::async_runtime::spawn(launch_engine);
                } else {
                    launch_engine.await;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    type Run = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;
    type Launched = std::future::Ready<anyhow::Result<Run>>;

    /// 끄기 요청이 오면 `None`으로 답하고 `release`가 올 때까지 정리 중인 척하는 런타임
    fn fake_launch(release: Option<oneshot::Receiver<()>>) -> impl FnOnce(Arc<Mutex<RuntimeView>>, mpsc::UnboundedReceiver<Request>) -> Launched {
        move |_view, mut rx| {
            std::future::ready(Ok(Box::pin(async move {
                while let Some(r) = rx.recv().await {
                    if let Request::Shutdown(reply) = r {
                        let _ = reply.send(None);
                        if let Some(rel) = release {
                            let _ = rel.await;
                        }
                        return;
                    }
                }
            })))
        }
    }

    /// 키 없음·인증 실패처럼 시작 단계에서 실패하는 런타임
    fn failing_launch(why: &'static str) -> impl FnOnce(Arc<Mutex<RuntimeView>>, mpsc::UnboundedReceiver<Request>) -> Launched {
        move |_, _| std::future::ready(Err(anyhow::anyhow!(why)))
    }

    /// 오늘 KST h:m
    fn kst(h: u32, m: u32) -> chrono::DateTime<chrono::FixedOffset> {
        crate::clock::now_kst().date_naive().and_hms_opt(h, m, 0).unwrap().and_local_timezone(crate::clock::kst()).single().unwrap()
    }

    fn block_on<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap().block_on(f)
    }

    fn wait_status(shared: &Shared, mode: EngineKey, want: EngineStatus) {
        for _ in 0..200 {
            if shared.lock().unwrap().status(mode) == want {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("status {:?} != {want:?}", shared.lock().unwrap().status(mode));
    }

    #[test]
    fn live_missing_keys_fails_only_live() {
        let shared = Shared::default();
        assert_eq!(block_on(start(&shared, (Market::Kr, TradingMode::Paper), fake_launch(None))), Ok(()));
        assert!(block_on(start(&shared, (Market::Kr, TradingMode::Live), failing_launch("키체인 stock-daytrader/live/app_key 없음"))).is_err());
        let m = shared.lock().unwrap();
        assert_eq!(m.status((Market::Kr, TradingMode::Live)), EngineStatus::Failed("키체인 stock-daytrader/live/app_key 없음".into()));
        assert_eq!(m.status((Market::Kr, TradingMode::Paper)), EngineStatus::Running);
        assert!(m.is_base((Market::Kr, TradingMode::Paper)), "실전이 실패하면 모의가 기준 엔진이다");
        assert!(m.send((Market::Kr, TradingMode::Live), Request::Stop).is_err(), "실패한 엔진에는 요청이 가지 않는다");
    }

    #[test]
    fn is_base_prefers_running_live() {
        let mut m = EngineManager::default();
        let handle = |status| EngineHandle { view: Default::default(), requests: mpsc::unbounded_channel().0, status };
        m.handles.insert((Market::Kr, TradingMode::Paper), handle(EngineStatus::Running));
        m.handles.insert((Market::Kr, TradingMode::Live), handle(EngineStatus::Running));
        assert!(m.is_base((Market::Kr, TradingMode::Live)) && !m.is_base((Market::Kr, TradingMode::Paper)));
        m.handles.insert((Market::Kr, TradingMode::Live), handle(EngineStatus::Stopping));
        assert!(!m.is_base((Market::Kr, TradingMode::Live)) && m.is_base((Market::Kr, TradingMode::Paper)), "끄는 중인 실전은 기준이 아니다");
    }

    #[test]
    fn midday_writer_is_first_eligible_running_engine() {
        let mut m = EngineManager::default();
        let handle = |status| EngineHandle { view: Default::default(), requests: mpsc::unbounded_channel().0, status };
        m.handles.insert((Market::Kr, TradingMode::Paper), handle(EngineStatus::Running));
        m.handles.insert((Market::Kr, TradingMode::Live), handle(EngineStatus::Running));
        assert!(m.may_write((Market::Kr, TradingMode::Paper), ContextWrite::Midday), "중지·정지로 자격 없는 실전이 모의의 정오 파일을 막지 않는다");
        assert!(!m.may_write((Market::Kr, TradingMode::Paper), ContextWrite::Latest), "latest.json은 실행 중인 실전이 쓴다");
        m.handles[&(Market::Kr, TradingMode::Live)].view.lock().unwrap().midday_eligible = true;
        assert!(m.may_write((Market::Kr, TradingMode::Live), ContextWrite::Midday) && !m.may_write((Market::Kr, TradingMode::Paper), ContextWrite::Midday), "작성자는 하나");
    }

    #[test]
    fn us_engine_is_separate_from_kr_engine_of_same_mode() {
        let shared = Shared::default();
        let kr = (Market::Kr, TradingMode::Paper);
        let us = (Market::Us, TradingMode::Paper);
        block_on(start(&shared, kr, fake_launch(None))).unwrap();
        assert!(block_on(start(&shared, us, failing_launch("키 없음"))).is_err());
        let m = shared.lock().unwrap();
        assert_eq!((m.status(kr), m.status(us)), (EngineStatus::Running, EngineStatus::Failed("키 없음".into())));
        assert!(m.is_base(kr), "미장 엔진 상태가 국장 컨텍스트 작성자를 바꾸지 않는다");
        assert!(m.send(us, Request::Stop).is_err());
    }

    #[test]
    fn same_mode_engines_share_one_kis_client() {
        let shared = Shared::default();
        let dir = tempfile::tempdir().unwrap();
        let build = || KisClient::new(TradingMode::Paper, "k".into(), "s".into(), "12345678-01".into(), dir.path(), std::time::Duration::ZERO, 0, std::time::Duration::ZERO);
        let first = shared_client(&shared, TradingMode::Paper, build).unwrap();
        let second = shared_client(&shared, TradingMode::Paper, || anyhow::bail!("다시 만들지 않는다")).unwrap();
        assert!(Arc::ptr_eq(&first, &second), "토큰·호출 간격을 같이 쓴다");
        drop((first, second));
        assert!(shared_client(&shared, TradingMode::Paper, || anyhow::bail!("키 없음")).is_err(), "쓰는 엔진이 없으면 새로 만든다");
    }

    #[test]
    fn live_enable_requires_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let called = AtomicBool::new(false);
        let spy = |v, rx| -> Launched {
            called.store(true, Ordering::SeqCst);
            fake_launch(None)(v, rx)
        };
        assert_eq!(block_on(set_enabled(&shared, dir.path(), (Market::Kr, TradingMode::Live), true, false, kst(10, 0), spy)), Err("확인 필요".to_string()));
        assert!(!called.load(Ordering::SeqCst), "확인 없이는 시작하지 않는다");
        assert!(!dir.path().join("settings.json").exists(), "확인 없이는 설정을 바꾸지 않는다");
        assert_eq!(shared.lock().unwrap().status((Market::Kr, TradingMode::Live)), EngineStatus::Off);

        assert_eq!(block_on(set_enabled(&shared, dir.path(), (Market::Kr, TradingMode::Live), true, true, kst(10, 0), fake_launch(None))), Ok(None));
        assert_eq!(shared.lock().unwrap().status((Market::Kr, TradingMode::Live)), EngineStatus::Running);
        assert!(config::load_settings(dir.path()).unwrap().engines.live.enabled);
    }

    #[test]
    fn disable_shows_stopping_until_engine_exits() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let (release, rel_rx) = oneshot::channel();
        block_on(start(&shared, (Market::Kr, TradingMode::Paper), fake_launch(Some(rel_rx)))).unwrap();
        assert_eq!(block_on(set_enabled(&shared, dir.path(), (Market::Kr, TradingMode::Paper), false, false, kst(10, 0), fake_launch(None))), Ok(None));
        assert!(!config::load_settings(dir.path()).unwrap().engines.paper.enabled, "끄기는 바로 저장한다");
        assert_eq!(shared.lock().unwrap().status((Market::Kr, TradingMode::Paper)), EngineStatus::Stopping);
        assert!(block_on(start(&shared, (Market::Kr, TradingMode::Paper), fake_launch(None))).is_err(), "정리 중에는 다시 켜지 않는다");
        release.send(()).unwrap();
        wait_status(&shared, (Market::Kr, TradingMode::Paper), EngineStatus::Off);
    }

    #[test]
    fn reenable_same_day_refused() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let journal = engine_dir_in(dir.path(), Market::Kr, TradingMode::Paper).join("journal");
        std::fs::create_dir_all(&journal).unwrap();
        std::fs::write(journal.join(format!("{}.json", kst(10, 0).date_naive())), "{}").unwrap();
        assert_eq!(
            block_on(set_enabled(&shared, dir.path(), (Market::Kr, TradingMode::Paper), true, false, kst(10, 0), fake_launch(None))),
            Err("오늘 이미 중지된 엔진입니다. 다음 거래일부터 다시 켤 수 있습니다".to_string())
        );
        assert!(!dir.path().join("settings.json").exists(), "거절하면 켜짐을 저장하지 않는다");
        assert_eq!(shared.lock().unwrap().status((Market::Kr, TradingMode::Paper)), EngineStatus::Off);
    }

    #[test]
    fn reenable_after_close_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let journal = engine_dir_in(dir.path(), Market::Kr, TradingMode::Paper).join("journal");
        std::fs::create_dir_all(&journal).unwrap();
        std::fs::write(journal.join(format!("{}.json", kst(17, 0).date_naive())), "{}").unwrap();
        config::save_settings(dir.path(), &config::Settings { engines: {
            let mut e = config::Engines::default();
            e.paper.enabled = false;
            e
        }, ..Default::default() }).unwrap();
        assert_eq!(block_on(set_enabled(&shared, dir.path(), (Market::Kr, TradingMode::Paper), true, false, kst(17, 0), fake_launch(None))), Ok(None), "장 마감(15:30) 뒤 켜기는 오늘 기록을 건드리지 않는다");
        assert_eq!(shared.lock().unwrap().status((Market::Kr, TradingMode::Paper)), EngineStatus::Running);
        assert!(config::load_settings(dir.path()).unwrap().engines.paper.enabled);
    }

    #[test]
    fn connection_failure_fails_engine_without_persisting() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let res = block_on(set_enabled(&shared, dir.path(), (Market::Kr, TradingMode::Live), true, true, kst(10, 0), failing_launch("KIS 인증 확인 실패: token HTTP 403")));
        assert_eq!(res, Err("KIS 인증 확인 실패: token HTTP 403".to_string()));
        let m = shared.lock().unwrap();
        assert_eq!(m.status((Market::Kr, TradingMode::Live)), EngineStatus::Failed("KIS 인증 확인 실패: token HTTP 403".into()));
        assert!(!m.is_base((Market::Kr, TradingMode::Live)));
        assert!(!dir.path().join("settings.json").exists(), "연결 실패면 켜짐을 저장하지 않는다");
    }
}
