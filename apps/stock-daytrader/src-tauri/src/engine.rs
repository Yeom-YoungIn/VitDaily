use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_notification::NotificationExt;
use tokio::sync::{mpsc, oneshot};

use crate::config::{self, TradingMode};
use crate::broker::Broker;
use crate::events::Level;
use crate::kis::KisClient;
use crate::runtime::{self, ContextWrite, Request, RuntimeView};
use crate::storage::{data_dir, engine_dir, engine_dir_in};

tokio::task_local! {
    /// 엔진 태스크 안에서 찍히는 로그의 접두어
    static ENGINE: &'static str;
}

pub fn prefix(mode: TradingMode) -> &'static str {
    match mode {
        TradingMode::Paper => "[모의]",
        TradingMode::Live => "[실전]",
    }
}

/// 로그 포매터가 붙일 접두어. 엔진 태스크 밖이면 빈 문자열.
pub fn log_prefix() -> &'static str {
    ENGINE.try_with(|p| *p).unwrap_or("")
}

/// 엔진 알림. 본문과 로그 모두 `[모의]`/`[실전]`으로 시작한다.
pub fn notify(app: &AppHandle, mode: TradingMode, msg: &str) {
    ENGINE.sync_scope(prefix(mode), || {
        log::warn!("notify: {msg}");
        runtime::record_event(&engine_dir(mode), Level::Info, "Trading Engine", "알림", Some(msg.into()));
    });
    let body = format!("{} {msg}", prefix(mode));
    if let Err(e) = app.notification().builder().title("Stock Daytrader").body(body).show() {
        log::error!("notification failed: {e}");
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
    pub handles: HashMap<TradingMode, EngineHandle>,
}

/// `app.manage`로 두는 공유 관리자
pub type Shared = Arc<Mutex<EngineManager>>;

impl EngineManager {
    pub fn status(&self, mode: TradingMode) -> EngineStatus {
        self.handles.get(&mode).map_or(EngineStatus::Off, |h| h.status.clone())
    }

    /// 실행 중인 엔진 중 실전 우선. 컨텍스트 파일은 기준 엔진만 쓴다.
    pub fn is_base(&self, mode: TradingMode) -> bool {
        let running = |m| self.status(m) == EngineStatus::Running;
        running(mode) && (mode == TradingMode::Live || !running(TradingMode::Live))
    }

    /// 컨텍스트 파일 작성자. latest.json은 기준 엔진이, midday.json은 쓸 자격이 있는 실행 중 엔진 중 실전 우선으로 쓴다.
    /// 정오 파일은 자격(정오 재판단 대상)이 있는 엔진만 묻는다. 상대 자격은 그 엔진 화면 상태로 본다.
    pub fn may_write(&self, mode: TradingMode, kind: ContextWrite) -> bool {
        match kind {
            ContextWrite::Latest => self.is_base(mode),
            ContextWrite::Midday => {
                let running = |m| self.status(m) == EngineStatus::Running;
                let live_writes = || running(TradingMode::Live) && self.handles[&TradingMode::Live].view.lock().unwrap().midday_eligible;
                running(mode) && (mode == TradingMode::Live || !live_writes())
            }
        }
    }

    pub fn handle(&self, mode: TradingMode) -> Option<EngineHandle> {
        self.handles.get(&mode).cloned()
    }

    /// 그 엔진에만 요청을 보낸다.
    pub fn send(&self, mode: TradingMode, r: Request) -> Result<(), String> {
        let not_running = || "자동매매가 실행 중이 아닙니다".to_string();
        self.handles.get(&mode).ok_or_else(not_running)?.requests.send(r).map_err(|_| not_running())
    }
}

/// `launch`가 브로커를 만들고 연결을 확인한 뒤 런타임 future를 돌려준다. 실패하면 그 엔진만 `Failed`로 둔다.
pub async fn start<F, L, Fut>(shared: &Shared, mode: TradingMode, launch: F) -> Result<(), String>
where
    F: FnOnce(Arc<Mutex<RuntimeView>>, mpsc::UnboundedReceiver<Request>) -> L,
    L: Future<Output = anyhow::Result<Fut>>,
    Fut: Future<Output = ()> + Send + 'static,
{
    let (tx, rx) = mpsc::unbounded_channel();
    let view = Arc::new(Mutex::new(RuntimeView { mode: Some(mode), ..Default::default() }));
    {
        let mut m = shared.lock().unwrap();
        match m.status(mode) {
            EngineStatus::Running | EngineStatus::Starting => return Ok(()),
            EngineStatus::Stopping => return Err("보유분을 정리하며 끄는 중입니다. 끝난 뒤 다시 켜세요".into()),
            EngineStatus::Off | EngineStatus::Failed(_) => {}
        }
        m.handles.insert(mode, EngineHandle { view: view.clone(), requests: tx, status: EngineStatus::Starting });
    }
    let set = |status| {
        if let Some(h) = shared.lock().unwrap().handles.get_mut(&mode) {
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
        if let Some(h) = m.handles.get_mut(&mode).filter(|h| h.status == EngineStatus::Starting) {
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
        log::warn!("{} 엔진 종료: {end:?}", prefix(mode));
        if let Some(h) = shared.lock().unwrap().handles.get_mut(&mode) {
            h.status = end;
        }
    });
    Ok(())
}

fn persist_enabled(dir: &Path, mode: TradingMode, enabled: bool) -> Result<(), String> {
    let saved = config::load_settings(dir).and_then(|mut s| {
        s.engines.get_mut(mode).enabled = enabled;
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
/// `now`는 KST 현재 시각(테스트에서 주입).
#[allow(clippy::too_many_arguments)]
pub async fn set_enabled<F, L, Fut>(
    shared: &Shared,
    dir: &Path,
    mode: TradingMode,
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
        if mode == TradingMode::Live && !confirmed {
            return Err("확인 필요".into());
        }
        let status = shared.lock().unwrap().status(mode);
        // 장 마감 뒤에 시작한 실행은 오늘 마감 처리를 하지 않으므로 오늘 기록을 덮지 않는다. 마감 시각을 모르면 막는 쪽으로 본다.
        let before_close = config::load_settings(dir).ok().and_then(|s| crate::clock::parse_hm(&s.times.day_close).ok()).is_none_or(|close| now.time() < close);
        if before_close && !matches!(status, EngineStatus::Running | EngineStatus::Starting) && ran_today(&engine_dir_in(dir, mode), now.date_naive()) {
            return Err("오늘 이미 중지된 엔진입니다. 다음 거래일부터 다시 켤 수 있습니다".into());
        }
        start(shared, mode, launch).await?;
        // 시작하는 사이 끄기가 들어왔으면(Stopping) 켜짐을 저장하지 않는다.
        if shared.lock().unwrap().status(mode) != EngineStatus::Running {
            return Ok(None);
        }
        return Ok(persist_enabled(dir, mode, true).err());
    }
    // 저장이 실패해도 끄기는 진행한다(실제 주문을 멈추는 쪽이 우선).
    let saved = persist_enabled(dir, mode, false).err();
    let requests = {
        let mut m = shared.lock().unwrap();
        match m.handles.get_mut(&mode) {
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

/// 실제 KIS 런타임. 키가 없거나 설정을 못 읽거나 KIS 인증에 실패하면 알리고 Err.
pub async fn launch_kis(
    app: AppHandle,
    shared: Shared,
    mode: TradingMode,
    view: Arc<Mutex<RuntimeView>>,
    rx: mpsc::UnboundedReceiver<Request>,
) -> anyhow::Result<impl Future<Output = ()> + Send + 'static> {
    let dir = data_dir();
    let edir = engine_dir(mode);
    let built = config::load_settings(&dir).and_then(|s| {
        use std::time::Duration;
        KisClient::from_keyring(mode, &edir, Duration::from_millis(s.kis_min_interval_ms), s.kis_rate_limit_retries, Duration::from_millis(s.kis_rate_limit_backoff_ms))
    });
    let fail = |e: &anyhow::Error| {
        runtime::record_event(&edir, Level::Error, "Broker API", "KIS 초기 연결 실패", Some(format!("{e:#}")));
        notify(&app, mode, &format!("자동매매가 시작되지 않았습니다(설정 또는 KIS 자격증명 확인): {e:#}"));
    };
    let kis = built.inspect_err(fail)?;
    ENGINE.scope(prefix(mode), kis.check_connection()).await.inspect_err(fail)?;
    runtime::record_event(&edir, Level::Info, "Broker API", "KIS 인증 확인", None);
    {
        let mut view = view.lock().unwrap();
        view.api_latency_ms = kis.api_latency_ms();
        view.broker_ok = view.api_latency_ms.map(|_| true);
    }
    let may_write = move |kind| shared.lock().unwrap().may_write(mode, kind);
    Ok(ENGINE.scope(prefix(mode), runtime::run(app, kis, mode, edir, dir, view, rx, may_write)))
}

/// 앱 시작 때 enabled인 엔진을 켠다. 실전이 다시 켜지면 반드시 알린다.
pub fn start_enabled(app: &AppHandle, shared: &Shared) {
    let s = match config::load_settings(&data_dir()) {
        Ok(s) => s,
        Err(e) => {
            // 어느 엔진을 켤지 모르므로 둘 다 켜지 않는다.
            log::error!("engines not started: {e:#}");
            if let Err(n) = app.notification().builder().title("Stock Daytrader").body(format!("자동매매가 시작되지 않았습니다(설정 확인): {e:#}")).show() {
                log::error!("notification failed: {n}");
            }
            return;
        }
    };
    let (app, shared) = (app.clone(), shared.clone());
    tauri::async_runtime::spawn(async move {
        for (mode, on) in [(TradingMode::Paper, s.engines.paper.enabled), (TradingMode::Live, s.engines.live.enabled)] {
            if !on {
                continue;
            }
            let started = start(&shared, mode, |view, rx| launch_kis(app.clone(), shared.clone(), mode, view, rx)).await;
            if started.is_ok() && mode == TradingMode::Live {
                notify(&app, mode, "앱 재시작으로 실전 엔진이 다시 켜졌습니다");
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

    fn wait_status(shared: &Shared, mode: TradingMode, want: EngineStatus) {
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
        assert_eq!(block_on(start(&shared, TradingMode::Paper, fake_launch(None))), Ok(()));
        assert!(block_on(start(&shared, TradingMode::Live, failing_launch("키체인 stock-daytrader/live/app_key 없음"))).is_err());
        let m = shared.lock().unwrap();
        assert_eq!(m.status(TradingMode::Live), EngineStatus::Failed("키체인 stock-daytrader/live/app_key 없음".into()));
        assert_eq!(m.status(TradingMode::Paper), EngineStatus::Running);
        assert!(m.is_base(TradingMode::Paper), "실전이 실패하면 모의가 기준 엔진이다");
        assert!(m.send(TradingMode::Live, Request::Stop).is_err(), "실패한 엔진에는 요청이 가지 않는다");
    }

    #[test]
    fn is_base_prefers_running_live() {
        let mut m = EngineManager::default();
        let handle = |status| EngineHandle { view: Default::default(), requests: mpsc::unbounded_channel().0, status };
        m.handles.insert(TradingMode::Paper, handle(EngineStatus::Running));
        m.handles.insert(TradingMode::Live, handle(EngineStatus::Running));
        assert!(m.is_base(TradingMode::Live) && !m.is_base(TradingMode::Paper));
        m.handles.insert(TradingMode::Live, handle(EngineStatus::Stopping));
        assert!(!m.is_base(TradingMode::Live) && m.is_base(TradingMode::Paper), "끄는 중인 실전은 기준이 아니다");
    }

    #[test]
    fn midday_writer_is_first_eligible_running_engine() {
        let mut m = EngineManager::default();
        let handle = |status| EngineHandle { view: Default::default(), requests: mpsc::unbounded_channel().0, status };
        m.handles.insert(TradingMode::Paper, handle(EngineStatus::Running));
        m.handles.insert(TradingMode::Live, handle(EngineStatus::Running));
        assert!(m.may_write(TradingMode::Paper, ContextWrite::Midday), "중지·정지로 자격 없는 실전이 모의의 정오 파일을 막지 않는다");
        assert!(!m.may_write(TradingMode::Paper, ContextWrite::Latest), "latest.json은 실행 중인 실전이 쓴다");
        m.handles[&TradingMode::Live].view.lock().unwrap().midday_eligible = true;
        assert!(m.may_write(TradingMode::Live, ContextWrite::Midday) && !m.may_write(TradingMode::Paper, ContextWrite::Midday), "작성자는 하나");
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
        assert_eq!(block_on(set_enabled(&shared, dir.path(), TradingMode::Live, true, false, kst(10, 0), spy)), Err("확인 필요".to_string()));
        assert!(!called.load(Ordering::SeqCst), "확인 없이는 시작하지 않는다");
        assert!(!dir.path().join("settings.json").exists(), "확인 없이는 설정을 바꾸지 않는다");
        assert_eq!(shared.lock().unwrap().status(TradingMode::Live), EngineStatus::Off);

        assert_eq!(block_on(set_enabled(&shared, dir.path(), TradingMode::Live, true, true, kst(10, 0), fake_launch(None))), Ok(None));
        assert_eq!(shared.lock().unwrap().status(TradingMode::Live), EngineStatus::Running);
        assert!(config::load_settings(dir.path()).unwrap().engines.live.enabled);
    }

    #[test]
    fn disable_shows_stopping_until_engine_exits() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let (release, rel_rx) = oneshot::channel();
        block_on(start(&shared, TradingMode::Paper, fake_launch(Some(rel_rx)))).unwrap();
        assert_eq!(block_on(set_enabled(&shared, dir.path(), TradingMode::Paper, false, false, kst(10, 0), fake_launch(None))), Ok(None));
        assert!(!config::load_settings(dir.path()).unwrap().engines.paper.enabled, "끄기는 바로 저장한다");
        assert_eq!(shared.lock().unwrap().status(TradingMode::Paper), EngineStatus::Stopping);
        assert!(block_on(start(&shared, TradingMode::Paper, fake_launch(None))).is_err(), "정리 중에는 다시 켜지 않는다");
        release.send(()).unwrap();
        wait_status(&shared, TradingMode::Paper, EngineStatus::Off);
    }

    #[test]
    fn reenable_same_day_refused() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let journal = engine_dir_in(dir.path(), TradingMode::Paper).join("journal");
        std::fs::create_dir_all(&journal).unwrap();
        std::fs::write(journal.join(format!("{}.json", kst(10, 0).date_naive())), "{}").unwrap();
        assert_eq!(
            block_on(set_enabled(&shared, dir.path(), TradingMode::Paper, true, false, kst(10, 0), fake_launch(None))),
            Err("오늘 이미 중지된 엔진입니다. 다음 거래일부터 다시 켤 수 있습니다".to_string())
        );
        assert!(!dir.path().join("settings.json").exists(), "거절하면 켜짐을 저장하지 않는다");
        assert_eq!(shared.lock().unwrap().status(TradingMode::Paper), EngineStatus::Off);
    }

    #[test]
    fn reenable_after_close_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let journal = engine_dir_in(dir.path(), TradingMode::Paper).join("journal");
        std::fs::create_dir_all(&journal).unwrap();
        std::fs::write(journal.join(format!("{}.json", kst(17, 0).date_naive())), "{}").unwrap();
        config::save_settings(dir.path(), &config::Settings { engines: config::Engines { paper: config::EngineSettings { enabled: false, daily_budget_krw: 0 }, ..Default::default() }, ..Default::default() }).unwrap();
        assert_eq!(block_on(set_enabled(&shared, dir.path(), TradingMode::Paper, true, false, kst(17, 0), fake_launch(None))), Ok(None), "장 마감(15:30) 뒤 켜기는 오늘 기록을 건드리지 않는다");
        assert_eq!(shared.lock().unwrap().status(TradingMode::Paper), EngineStatus::Running);
        assert!(config::load_settings(dir.path()).unwrap().engines.paper.enabled);
    }

    #[test]
    fn connection_failure_fails_engine_without_persisting() {
        let dir = tempfile::tempdir().unwrap();
        let shared = Shared::default();
        let res = block_on(set_enabled(&shared, dir.path(), TradingMode::Live, true, true, kst(10, 0), failing_launch("KIS 인증 확인 실패: token HTTP 403")));
        assert_eq!(res, Err("KIS 인증 확인 실패: token HTTP 403".to_string()));
        let m = shared.lock().unwrap();
        assert_eq!(m.status(TradingMode::Live), EngineStatus::Failed("KIS 인증 확인 실패: token HTTP 403".into()));
        assert!(!m.is_base(TradingMode::Live));
        assert!(!dir.path().join("settings.json").exists(), "연결 실패면 켜짐을 저장하지 않는다");
    }
}
