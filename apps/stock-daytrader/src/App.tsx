import { useEffect, useState } from "react";
import { api, errorText, isMock } from "./api";
import { kstTime, marketTime } from "./clock";
import { Button } from "./components/common/Button";
import { Modal } from "./components/common/Modal";
import { RefreshControl, initialRefreshSeconds } from "./components/dashboard/RefreshControl";
import { Header } from "./components/layout/Header";
import { Icon } from "./components/layout/Icons";
import { BtcEngineTabs, MarketTabs } from "./components/layout/MarketTabs";
import { MobileHeader } from "./components/layout/MobileHeader";
import { Sidebar } from "./components/layout/Sidebar";
import type { Page } from "./components/layout/navigation";
import { SettingsModal } from "./components/settings/SettingsModal";
import Dashboard from "./pages/Dashboard";
import Holdings from "./pages/Holdings";
import Accuracy from "./pages/Accuracy";
import Retro from "./pages/Retro";
import SystemLog from "./pages/SystemLog";
import Trades from "./pages/Trades";
import { RefreshTick } from "./pages/screenControls";
import { isBtc, isUsZone, MarketContext, marketFormat, marketLabel } from "./market";
import type { DashboardView, EngineInfo, Market, Mode } from "./types";

const modeStorageKey = "autotrade.view-mode";
const marketStorageKey = "autotrade.view-market";
const markets: Market[] = ["Kr", "Us", "Btc", "BtcUs"];

function initialMarket(): Market {
  try {
    const saved = localStorage.getItem(marketStorageKey);
    return markets.find((market) => market === saved) ?? "Kr";
  } catch {
    return "Kr";
  }
}

function clockText(market: Market) {
  return isUsZone(market) ? `${marketTime(market)} ET · ${kstTime()} KST` : `${kstTime()} KST`;
}

function initialMode(): Mode {
  try {
    return localStorage.getItem(modeStorageKey) === "Live" ? "Live" : "Paper";
  } catch {
    return "Paper";
  }
}

type DashboardLoad = { view: string; data: DashboardView | null; error: string | null };
type Action = "stop" | "resume" | "unhalt";

const actions: Record<Action, { title: string; detail: string; label: string }> = {
  stop: { title: "오늘 거래 중지", detail: "선택한 엔진의 오늘 거래를 중지하고 보유분을 정리합니다.", label: "거래 중지" },
  resume: { title: "오늘 거래 재개", detail: "가장 최근 AI 판단으로 투표해 오늘 거래를 다시 시작합니다.", label: "수동 재개" },
  unhalt: { title: "월 손실 정지 해제", detail: "월 손실 한도는 다음 계획 시점의 계좌 평가액부터 다시 계산합니다.", label: "정지 해제" },
};

function statusLabel(engine: EngineInfo | undefined, dashboard: DashboardView | null) {
  if (!engine) return { label: "엔진 상태 확인 중", active: false };
  if (engine.status === "Starting") return { label: "엔진 시작 중", active: false };
  if (engine.status === "Stopping") return { label: "보유분 정리 중", active: false };
  if (!engine.has_keys) return { label: "키 미등록", active: false };
  if (typeof engine.status === "object") return { label: "연결 실패", active: false };
  if (engine.status === "Off") return { label: "엔진 꺼짐", active: false };
  if (dashboard?.halted || dashboard?.today?.status.startsWith("종료")) {
    return { label: "자동 거래가 중지되었어요", active: false };
  }
  if (dashboard?.today?.status === "쉼") return { label: "오늘은 거래를 쉬어요", active: false };
  return { label: "엔진 실행 중", active: true };
}

export default function App() {
  const [page, setPage] = useState<Page>("dashboard");
  const [chosenMode, setMode] = useState<Mode>(initialMode);
  const [market, setMarket] = useState<Market>(initialMarket);
  const mode: Mode = chosenMode;
  const [btcMarket, setBtcMarket] = useState<Market>(() => isBtc(market) ? market : "Btc");
  const viewKey = `${market}/${mode}`;
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [engines, setEngines] = useState<EngineInfo[]>([]);
  const [engineError, setEngineError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState<DashboardLoad | null>(null);
  const [revision, setRevision] = useState(0);
  const [currentTime, setCurrentTime] = useState(() => clockText(market));
  const [confirmation, setConfirmation] = useState<{ action: Action; market: Market; mode: Mode } | null>(null);
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<{ view: string; message: string } | null>(null);
  const [refreshSeconds, setRefreshSeconds] = useState(initialRefreshSeconds);
  const [dashboardLoading, setDashboardLoading] = useState(false);
  const [dashboardTick, setDashboardTick] = useState(0);

  const refresh = () => setRevision((value) => value + 1);
  // 설정 저장·거래 중지 등의 refresh와 달리, 보고 있는 화면 데이터까지 다시 받는다.
  const [screenTick, setScreenTick] = useState(0);
  const refreshScreen = () => {
    setScreenTick((value) => value + 1);
    refresh();
  };
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      // 한글 입력 상태에서도 잡히도록 물리 키(code)로 본다.
      if ((event.metaKey || event.ctrlKey) && !event.shiftKey && !event.altKey && event.code === "KeyR") {
        event.preventDefault();
        if (!event.repeat) refreshScreen();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  const chooseMarket = (next: Market) => {
    if (next === market) return;
    setLoaded(null);
    setMarket(next);
    if (isBtc(next)) setBtcMarket(next);
    try { localStorage.setItem(marketStorageKey, next); } catch { /* 저장소 접근이 막혀도 시장 탭은 바뀐다. */ }
  };
  useEffect(() => {
    setCurrentTime(clockText(market));
    const timer = window.setInterval(() => setCurrentTime(clockText(market)), 1000);
    return () => window.clearInterval(timer);
  }, [market]);

  useEffect(() => {
    let active = true;
    let timer: number;
    async function load() {
      let interval = 5000;
      try {
        const value = await api.getEngines();
        if (!value.some(({ status }) => status === "Starting" || status === "Stopping")) interval = 15000;
        if (active) {
          setEngines(value);
          setEngineError(null);
        }
      } catch (cause) {
        if (active) setEngineError(errorText(cause));
      } finally {
        if (active) timer = window.setTimeout(load, interval);
      }
    }
    void load();
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [revision, settingsOpen]);

  useEffect(() => {
    if (page !== "dashboard") return;
    let active = true;
    let timer: number;
    async function load() {
      setDashboardLoading(true);
      try {
        const data = await api.getDashboard(market, mode);
        if (active) setLoaded({ view: viewKey, data, error: null });
      } catch (cause) {
        if (active) setLoaded((prior) => ({ view: viewKey, data: prior?.view === viewKey ? prior.data : null, error: errorText(cause) }));
      } finally {
        if (active) {
          setDashboardLoading(false);
          timer = window.setTimeout(load, refreshSeconds * 1000);
        }
      }
    }
    void load();
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [page, market, mode, viewKey, revision, refreshSeconds, dashboardTick]);

  const view = loaded?.view === viewKey ? loaded : null;
  const dashboard = view?.data ?? null;
  const engine = engines.find((item) => item.market === market && item.mode === mode);
  const engineFailure = typeof engine?.status === "object" ? engine.status.Failed : null;
  const holdingsKey = `${viewKey}-${engine?.status === "Running" ? "running" : "off"}`;
  const systemOk = engineError || engineFailure || view?.error ? false : dashboard?.connection?.system_ok ?? (engine ? true : null);
  const showResume = mode === "Paper" && !!(dashboard?.today?.can_resume || dashboard?.today?.resume_block);
  const begin = (action: Action) => {
    setActionError(null);
    setConfirmation({ action, market, mode });
  };

  async function runAction() {
    if (!confirmation) return;
    const { action, market: targetMarket, mode: target } = confirmation;
    setBusy(true);
    try {
      if (action === "stop") await api.stopToday(targetMarket, target);
      if (action === "resume") await api.resumeTradingNow(targetMarket, target);
      if (action === "unhalt") await api.resumeTrading(targetMarket, target);
    } catch (cause) {
      setActionError({ view: `${targetMarket}/${target}`, message: errorText(cause) });
    } finally {
      setConfirmation(null);
      setBusy(false);
      refresh();
    }
  }

  return (
    <div className="app-layout">
      <Sidebar page={page} onPage={setPage} systemOk={systemOk} />
      <RefreshTick.Provider value={screenTick}>
      <main className="app-main">
        <MobileHeader page={page} onPage={setPage} />
        <MarketTabs market={market} btc={btcMarket} onMarket={chooseMarket} />
        <Header
          page={page} mode={mode}
          tabs={isBtc(market) ? <BtcEngineTabs market={market} onMarket={chooseMarket} /> : undefined}
          onMode={(next) => {
            if (next === mode) return;
            setLoaded(null);
            setMode(next);
            try { localStorage.setItem(modeStorageKey, next); } catch { /* 저장소 접근이 막혀도 조회 탭은 바뀐다. */ }
          }}
          onSettings={() => setSettingsOpen(true)}
          onRefresh={refreshScreen}
          status={statusLabel(engine, dashboard)}
          clock={currentTime}
          example={isMock}
          actions={page === "dashboard" ? <>
            <Button variant="danger" disabled={engine?.status !== "Running" || !dashboard?.today || busy} onClick={() => begin("stop")}>
              <Icon name="pause" />거래 중지
            </Button>
            {showResume && <Button variant="primary" disabled={!dashboard?.today?.can_resume || busy} onClick={() => begin("resume")}
              aria-describedby={dashboard?.today?.resume_block ? "resume-block" : undefined}>
              <Icon name="play" />수동 재개
            </Button>}
          </> : undefined}
        />
        {engineError && <p className="notice notice-error" role="alert">엔진 상태를 불러오지 못했습니다. {engineError}</p>}
        {engineFailure && <p className="notice notice-error" role="alert">{engineFailure}</p>}
        {actionError?.view === viewKey && <p className="notice notice-error" role="alert">{actionError.message}</p>}
        {page === "dashboard" && <>
          {showResume && dashboard?.today?.resume_block && <p className="notice" id="resume-block">재개 불가 · {dashboard.today.resume_block}</p>}
          {dashboard?.today?.monthly_loss_notice && <div className="notice halt-banner" role="alert">
            <span>{dashboard.today.monthly_loss_notice}</span>
            <Button disabled={busy} onClick={() => setSettingsOpen(true)}>설정 열기</Button>
          </div>}
          {dashboard?.halted && <div className="notice halt-banner" role="alert">
            <span>월 손실 한도에 도달해 자동 거래가 중지됐습니다.</span><Button disabled={busy} onClick={() => begin("unhalt")}>정지 해제</Button>
          </div>}
          <Dashboard key={viewKey} market={market} mode={mode} dashboard={dashboard} error={view?.error ?? null} refreshAction={
            <RefreshControl seconds={refreshSeconds} onSeconds={setRefreshSeconds} loading={dashboardLoading}
              onRefresh={() => setDashboardTick((value) => value + 1)} />
          } />
        </>}
        <MarketContext.Provider value={marketFormat(market)}>
          {page === "trades" && <Trades key={viewKey} market={market} mode={mode} />}
          {page === "holdings" && <Holdings key={holdingsKey} market={market} mode={mode} />}
          {page === "accuracy" && <Accuracy key={viewKey} market={market} mode={mode} />}
          {page === "retro" && <Retro key={viewKey} market={market} mode={mode} />}
          {page === "systemLog" && <SystemLog key={viewKey} market={market} mode={mode} />}
        </MarketContext.Provider>
      </main>
      </RefreshTick.Provider>
      {settingsOpen && <SettingsModal mode={mode} market={market} engines={engines} onClose={() => setSettingsOpen(false)} onChanged={refresh} />}
      {confirmation && <Modal title={actions[confirmation.action].title} busy={busy} onClose={() => setConfirmation(null)}>
        <p className="confirm-detail">{marketLabel[confirmation.market]} {confirmation.mode === "Live" ? "실전 투자. " : "모의 투자. "}{actions[confirmation.action].detail}</p>
        <div className="modal-actions">
          <Button disabled={busy} onClick={() => setConfirmation(null)}>취소</Button>
          <Button variant={confirmation.action === "stop" ? "danger" : "primary"} disabled={busy} onClick={() => void runAction()}>
            {actions[confirmation.action].label}
          </Button>
        </div>
      </Modal>}
    </div>
  );
}
