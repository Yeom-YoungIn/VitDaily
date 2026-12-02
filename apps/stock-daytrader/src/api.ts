import { invoke } from "@tauri-apps/api/core";
import { mockApi } from "./mocks";
import type { DashboardView, EngineInfo, EventLevel, HoldingsView, Mode, Settings, SystemLogView, TradeRow } from "./types";

export const isMock = !("__TAURI_INTERNALS__" in window);

export const api = {
  getDashboard: (mode: Mode) => isMock ? mockApi.getDashboard(mode) : invoke<DashboardView>("get_dashboard", { mode }),
  getEngines: () => isMock ? mockApi.getEngines() : invoke<EngineInfo[]>("get_engines"),
  setEngineEnabled: (mode: Mode, enabled: boolean, confirmed = false) => isMock
    ? mockApi.setEngineEnabled(mode, enabled, confirmed)
    : invoke<string | null>("set_engine_enabled", { mode, enabled, confirmed }),
  getSettings: () => isMock ? mockApi.getSettings() : invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => isMock ? mockApi.saveSettings(settings) : invoke<void>("save_settings", { settings }),
  saveKisCredentials: (mode: Mode, appKey: string, appSecret: string, accountNo: string) => isMock
    ? mockApi.saveKisCredentials(mode, appKey, appSecret, accountNo)
    : invoke<void>("save_kis_credentials", { mode, appKey, appSecret, accountNo }),
  stopToday: (mode: Mode) => isMock ? mockApi.stopToday(mode) : invoke<void>("stop_today", { mode }),
  resumeTrading: (mode: Mode) => isMock ? mockApi.resumeTrading(mode) : invoke<void>("resume_trading", { mode }),
  resumeTradingNow: (mode: Mode) => isMock ? mockApi.resumeTradingNow(mode) : invoke<string>("resume_trading_now", { mode }),
  getTrades: (mode: Mode, from: string, to: string) => isMock
    ? mockApi.getTrades(mode, from, to)
    : invoke<TradeRow[]>("get_trades", { mode, from, to }),
  getHoldings: (mode: Mode) => isMock ? mockApi.getHoldings(mode) : invoke<HoldingsView>("get_holdings", { mode }),
  getSystemLog: (mode: Mode, from: string, to: string, level?: EventLevel, service?: string, text?: string) => isMock
    ? mockApi.getSystemLog(mode, from, to, level, service, text)
    : invoke<SystemLogView>("get_system_log", { mode, from, to, level, service, text }),
};

export function errorText(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}
