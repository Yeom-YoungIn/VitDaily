import { Card } from "../components/common/Card";
import { DailyPnlChart } from "../components/dashboard/DailyPnlChart";
import { MinuteChart } from "../components/dashboard/MinuteChart";
import { HoldingsNow } from "../components/dashboard/HoldingsNow";
import { MetricCards } from "../components/dashboard/MetricCards";
import { RecentTrades } from "../components/dashboard/RecentTrades";
import { TodayTrades } from "../components/dashboard/TodayTrades";
import { TradingPlan } from "../components/dashboard/TradingPlan";
import type { ReactNode } from "react";
import type { DashboardView, Market } from "../types";
import { shiftHm } from "../clock";
import { MarketContext, marketFormat } from "../market";
import "./dashboard.css";

export default function Dashboard({ dashboard, error, market, refreshAction }: {
  dashboard: DashboardView | null; error: string | null; market: Market; refreshAction?: ReactNode;
}) {
  if (!dashboard) {
    return (
      <Card>
        <p className="empty-state" role={error ? "alert" : "status"}>
          {error ? `대시보드를 불러오지 못했습니다. ${error}` : "대시보드를 불러오는 중…"}
        </p>
      </Card>
    );
  }

  const { connection, last_error } = dashboard;
  const detail = error ?? connection.detail ?? last_error;
  const system = connection.system_ok === true ? "시스템 정상" : connection.system_ok === false ? "엔진 꺼짐" : "시스템 확인 중";
  const broker = connection.broker_ok === true ? "증권사 API 연결 정상"
    : connection.broker_ok === false ? "증권사 API 연결 실패" : "증권사 API 연결 미확인";
  const format = marketFormat(market, dashboard.fx_krw);
  const shift = dashboard.kst_offset_minutes;
  const usChart = market === "Us" ? {
    session: { open: 9 * 60 + 30, close: 16 * 60, hours: [10, 12, 14, 16] },
    price: (value: number) => value.toFixed(2),
    hourLabel: (h: number) => shift === undefined ? `${h}시 ET` : `${h}시 ET (${shiftHm(`${String(h).padStart(2, "0")}:00`, shift).slice(0, 2)}시 KST)`,
  } : {};
  return (
    <MarketContext.Provider value={format}>
    <div className="dashboard-grid">
      {detail && <p className="notice notice-error dashboard-error" role="alert">{detail}</p>}
      <MetricCards metrics={dashboard.metrics} running={dashboard.running_mode !== null} />
      <div className="dashboard-panels">
        <MinuteChart chart={dashboard.chart} action={refreshAction} money={format.money} {...usChart} />
        <HoldingsNow positions={dashboard.positions} running={dashboard.running_mode !== null} />
        <TradingPlan steps={dashboard.plan_steps} today={dashboard.today} />
        <DailyPnlChart rows={dashboard.daily_pnl} />
        <TodayTrades trades={dashboard.today_trades} />
        <RecentTrades rows={dashboard.recent_trades} />
      </div>
      <p className="dashboard-connection">
        <span className={`status-dot ${connection.system_ok && connection.broker_ok ? "status-ok" : connection.broker_ok === false ? "status-error" : ""}`} />
        {system} · {broker}
      </p>
    </div>
    </MarketContext.Provider>
  );
}
