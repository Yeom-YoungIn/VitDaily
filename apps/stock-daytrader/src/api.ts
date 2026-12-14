import { invoke } from "@tauri-apps/api/core";
import { disable, enable, isEnabled } from "@tauri-apps/plugin-autostart";
import { mockApi } from "./mocks";
import type { AccuracyReport, ComparisonReport, DashboardView, EngineInfo, EventLevel, HoldingsView, Market, Mode, RetroView, Settings, SystemLogView, TradeRow } from "./types";

export const isMock = !("__TAURI_INTERNALS__" in window);

export const api = {
  getDashboard: (market: Market, mode: Mode) => isMock ? mockApi.getDashboard(market, mode) : invoke<DashboardView>("get_dashboard", { market, mode }),
  getEngines: () => isMock ? mockApi.getEngines() : invoke<EngineInfo[]>("get_engines"),
  setEngineEnabled: (market: Market, mode: Mode, enabled: boolean, confirmed = false) => isMock
    ? mockApi.setEngineEnabled(market, mode, enabled, confirmed)
    : invoke<string | null>("set_engine_enabled", { market, mode, enabled, confirmed }),
  getSettings: () => isMock ? mockApi.getSettings() : invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) => isMock ? mockApi.saveSettings(settings) : invoke<void>("save_settings", { settings }),
  saveKisCredentials: (mode: Mode, appKey: string, appSecret: string, accountNo: string) => isMock
    ? mockApi.saveKisCredentials(mode, appKey, appSecret, accountNo)
    : invoke<void>("save_kis_credentials", { mode, appKey, appSecret, accountNo }),
  saveTossCredentials: (clientId: string, clientSecret: string, accountNo: string) => isMock
    ? mockApi.saveTossCredentials(clientId, clientSecret, accountNo)
    : invoke<void>("save_toss_credentials", { clientId, clientSecret, accountNo }),
  saveUpbitCredentials: (accessKey: string, secretKey: string) => isMock
    ? mockApi.saveUpbitCredentials(accessKey, secretKey)
    : invoke<void>("save_upbit_credentials", { accessKey, secretKey }),
  saveSlackWebhook: (url: string) => isMock ? mockApi.saveSlackWebhook(url) : invoke<void>("save_slack_webhook", { url }),
  getSlackWebhookSet: () => isMock ? mockApi.getSlackWebhookSet() : invoke<boolean>("get_slack_webhook_set"),
  sendSlackTest: () => isMock ? mockApi.sendSlackTest() : invoke<void>("send_slack_test"),
  stopToday: (market: Market, mode: Mode) => isMock ? mockApi.stopToday(market, mode) : invoke<void>("stop_today", { market, mode }),
  resumeTrading: (market: Market, mode: Mode) => isMock ? mockApi.resumeTrading(market, mode) : invoke<void>("resume_trading", { market, mode }),
  resumeTradingNow: (market: Market, mode: Mode) => isMock ? mockApi.resumeTradingNow(market, mode) : invoke<string>("resume_trading_now", { market, mode }),
  getTrades: (market: Market, mode: Mode, from: string, to: string) => isMock
    ? mockApi.getTrades(market, mode, from, to)
    : invoke<TradeRow[]>("get_trades", { market, mode, from, to }),
  getAccuracy: (market: Market, mode: Mode) => isMock ? mockApi.getAccuracy(market, mode) : invoke<AccuracyReport>("get_accuracy", { market, mode }),
  getComparison: (mode: Mode) => isMock ? mockApi.getComparison(mode) : invoke<ComparisonReport>("get_comparison", { mode }),
  getRetro: (market: Market, mode: Mode, date: string) => isMock ? mockApi.getRetro(market, mode, date) : invoke<RetroView | null>("get_retro", { market, mode, date }),
  getHoldings: (market: Market, mode: Mode) => isMock ? mockApi.getHoldings(market, mode) : invoke<HoldingsView>("get_holdings", { market, mode }),
  getSystemLog: (market: Market, mode: Mode, from: string, to: string, level?: EventLevel, service?: string, text?: string) => isMock
    ? mockApi.getSystemLog(market, mode, from, to, level, service, text)
    : invoke<SystemLogView>("get_system_log", { market, mode, from, to, level, service, text }),
  getAutostart: () => isMock ? mockApi.getAutostart() : isEnabled(),
  setAutostart: (on: boolean) => isMock ? mockApi.setAutostart(on) : on ? enable() : disable(),
};

export function errorText(error: unknown) {
  return error instanceof Error ? error.message : String(error);
}
