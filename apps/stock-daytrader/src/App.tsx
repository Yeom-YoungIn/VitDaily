import { useEffect, useState } from "react";
import { api, errorText, isMock } from "./api";
import { kstTime } from "./clock";
import { Button } from "./components/common/Button";
import { Modal } from "./components/common/Modal";
import { RefreshControl, initialRefreshSeconds } from "./components/dashboard/RefreshControl";
import { Header } from "./components/layout/Header";
import { Icon } from "./components/layout/Icons";
import { MobileHeader } from "./components/layout/MobileHeader";
import { Sidebar } from "./components/layout/Sidebar";
import type { Page } from "./components/layout/navigation";
import { SettingsModal } from "./components/settings/SettingsModal";
import Dashboard from "./pages/Dashboard";
import Holdings from "./pages/Holdings";
import SystemLog from "./pages/SystemLog";
import Trades from "./pages/Trades";
import type { DashboardView, EngineInfo, Mode } from "./types";

const modeStorageKey = "autotrade.view-mode";

function initialMode(): Mode {
  try {
    return localStorage.getItem(modeStorageKey) === "Live" ? "Live" : "Paper";
  } catch {
    return "Paper";
  }
}

type DashboardLoad = { mode: Mode; data: DashboardView | null; error: string | null };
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
  const [mode, setMode] = useState<Mode>(initialMode);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [engines, setEngines] = useState<EngineInfo[]>([]);
  const [engineError, setEngineError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState<DashboardLoad | null>(null);
  const [revision, setRevision] = useState(0);
  const [currentTime, setCurrentTime] = useState(() => kstTime());
  const [confirmation, setConfirmation] = useState<{ action: Action; mode: Mode } | null>(null);
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState<{ mode: Mode; message: string } | null>(null);
  const [refreshSeconds, setRefreshSeconds] = useState(initialRefreshSeconds);
  const [dashboardLoading, setDashboardLoading] = useState(false);
  const [dashboardTick, setDashboardTick] = useState(0);

  const refresh = () => setRevision((value) => value + 1);
  useEffect(() => {
    const timer = window.setInterval(() => setCurrentTime(kstTime()), 1000);
    return () => window.clearInterval(timer);
  }, []);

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
        const data = await api.getDashboard(mode);
        if (active) setLoaded({ mode, data, error: null });
      } catch (cause) {
        if (active) setLoaded((prior) => ({ mode, data: prior?.mode === mode ? prior.data : null, error: errorText(cause) }));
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
  }, [page, mode, revision, refreshSeconds, dashboardTick]);

  const view = loaded?.mode === mode ? loaded : null;
  const dashboard = view?.data ?? null;
  const engine = engines.find((item) => item.mode === mode);
  const engineFailure = typeof engine?.status === "object" ? engine.status.Failed : null;
  const holdingsKey = `${mode}-${engine?.status === "Running" ? "running" : "off"}`;
  const systemOk = engineError || engineFailure || view?.error ? false : dashboard?.connection?.system_ok ?? (engine ? true : null);
  const showResume = mode === "Paper" && !!(dashboard?.today?.can_resume || dashboard?.today?.resume_block);
  const begin = (action: Action) => {
    setActionError(null);
    setConfirmation({ action, mode });
  };

  async function runAction() {
    if (!confirmation) return;
    const { action, mode: target } = confirmation;
    setBusy(true);
    try {
      if (action === "stop") await api.stopToday(target);
      if (action === "resume") await api.resumeTradingNow(target);
      if (action === "unhalt") await api.resumeTrading(target);
    } catch (cause) {
      setActionError({ mode: target, message: errorText(cause) });
    } finally {
      setConfirmation(null);
      setBusy(false);
      refresh();
    }
  }

  return (
    <div className="app-layout">
      <Sidebar page={page} onPage={setPage} systemOk={systemOk} />
      <main className="app-main">
        <MobileHeader page={page} onPage={setPage} />
        <Header
          page={page} mode={mode} onMode={(next) => {
            if (next === mode) return;
            setLoaded(null);
            setMode(next);
            try { localStorage.setItem(modeStorageKey, next); } catch { /* 저장소 접근이 막혀도 조회 탭은 바뀐다. */ }
          }}
          onSettings={() => setSettingsOpen(true)}
          status={statusLabel(engine, dashboard)}
          kst={currentTime}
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
        {actionError?.mode === mode && <p className="notice notice-error" role="alert">{actionError.message}</p>}
        {page === "dashboard" && <>
          {showResume && dashboard?.today?.resume_block && <p className="notice" id="resume-block">재개 불가 · {dashboard.today.resume_block}</p>}
          {dashboard?.halted && <div className="notice halt-banner" role="alert">
            <span>월 손실 한도에 도달해 자동 거래가 중지됐습니다.</span><Button disabled={busy} onClick={() => begin("unhalt")}>정지 해제</Button>
          </div>}
          <Dashboard key={mode} dashboard={dashboard} error={view?.error ?? null} refreshAction={
            <RefreshControl seconds={refreshSeconds} onSeconds={setRefreshSeconds} loading={dashboardLoading}
              onRefresh={() => setDashboardTick((value) => value + 1)} />
          } />
        </>}
        {page === "trades" && <Trades key={mode} mode={mode} />}
        {page === "holdings" && <Holdings key={holdingsKey} mode={mode} />}
        {page === "systemLog" && <SystemLog key={mode} mode={mode} />}
      </main>
      {settingsOpen && <SettingsModal mode={mode} engines={engines} onClose={() => setSettingsOpen(false)} onChanged={refresh} />}
      {confirmation && <Modal title={actions[confirmation.action].title} busy={busy} onClose={() => setConfirmation(null)}>
        <p className="confirm-detail">{confirmation.mode === "Live" ? "실전 투자. " : "모의 투자. "}{actions[confirmation.action].detail}</p>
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
