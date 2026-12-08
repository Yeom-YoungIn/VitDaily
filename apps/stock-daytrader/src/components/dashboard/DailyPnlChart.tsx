import { useState } from "react";
import { marketDate, shiftDate } from "../../clock";
import { useMarket } from "../../market";
import type { DashboardView } from "../../types";
import { tone } from "../../pages/screenControls";
import { Card } from "../common/Card";
import { tickLabel, tickStep } from "./chartScale";

const periods = [
  { key: "week", label: "1주" },
  { key: "month", label: "1개월" },
  { key: "quarter", label: "3개월" },
] as const;
type Period = (typeof periods)[number]["key"];

function earliest(today: string, period: Period) {
  if (period === "week") return shiftDate(today, -6);
  const date = new Date(`${today}T00:00:00Z`);
  const day = date.getUTCDate();
  date.setUTCDate(1);
  date.setUTCMonth(date.getUTCMonth() - (period === "month" ? 1 : 3));
  const last = new Date(Date.UTC(date.getUTCFullYear(), date.getUTCMonth() + 1, 0)).getUTCDate();
  date.setUTCDate(Math.min(day, last));
  return date.toISOString().slice(0, 10);
}

const left = 37;
const right = 600;
const top = 12;
const bottom = 173;
const daysBetween = (from: string, to: string) => (Date.parse(to) - Date.parse(from)) / 86_400_000;

export function DailyPnlChart({ rows }: { rows: DashboardView["daily_pnl"] }) {
  const [period, setPeriod] = useState<Period>("month");
  const [hovered, setHovered] = useState<string | null>(null);
  const { market, signedMoney: signedWon } = useMarket();
  const today = marketDate(market);
  const from = earliest(today, period);
  const shown = rows.filter(({ date }) => date >= from && date <= today);
  const total = shown.reduce((sum, { pnl }) => sum + pnl, 0);
  const noTrade = Object.entries(shown.reduce<Record<string, number>>((acc, { no_trade }) => {
    if (no_trade) acc[no_trade] = (acc[no_trade] ?? 0) + 1;
    return acc;
  }, {}));
  const noTradeDays = noTrade.reduce((sum, [, n]) => sum + n, 0);
  const highest = Math.max(0, ...shown.map(({ pnl }) => pnl));
  const lowest = Math.min(0, ...shown.map(({ pnl }) => pnl));
  const step = tickStep((highest - lowest) / 3);
  const min = Math.floor(lowest / step) * step;
  const max = Math.max(min + step, Math.ceil(highest / step) * step);
  const ticks = Array.from({ length: Math.round((max - min) / step) + 1 }, (_, i) => min + i * step);
  const y = (amount: number) => bottom - (amount - min) / (max - min) * (bottom - top);
  const days = daysBetween(from, today);
  const space = (right - left) / (days + 1);
  const width = Math.min(26, space * 0.8);
  const center = (date: string) => left + (daysBetween(from, date) + 0.5) * space;
  const hover = shown.find(({ date }) => date === hovered);
  const labels = [
    { value: from, at: left, anchor: "start" },
    { value: shiftDate(from, Math.round(days / 2)), at: (left + right) / 2, anchor: "middle" },
    { value: today, at: right, anchor: "end" },
  ] as const;

  return (
    <Card className="dashboard-pnl">
      <div className="dashboard-card-heading">
        <h2 className="card-heading">일별 수익</h2>
        <div className="chart-period" role="group" aria-label="수익 조회 기간">
          {periods.map(({ key, label }) => <button key={key} type="button" aria-pressed={period === key} onClick={() => setPeriod(key)}>{label}</button>)}
        </div>
      </div>
      <p className="dashboard-caption">선택 기간 실현 손익</p>
      <strong className={`dashboard-pnl-total tone-${tone(total)}`}>{shown.length === 0 ? "—" : signedWon(total)}</strong>
      {shown.length ? (
        <div className="daily-chart-wrap">
        <svg className="dashboard-chart dashboard-daily-chart" viewBox="0 0 600 196" role="img"
          aria-label={`일별 실현 손익, ${from}부터 ${today}까지 합계 ${signedWon(total)}`} onPointerLeave={() => setHovered(null)}>
          {ticks.map((tick) => <g key={tick}>
            <line x1={left} x2={right} y1={y(tick)} y2={y(tick)} className={tick === 0 ? "chart-zero" : "chart-line"} />
            <text x={left - 6} y={y(tick) + 4} textAnchor="end">{tickLabel(tick)}</text>
          </g>)}
          {hover && <rect x={center(hover.date) - space / 2} y={top} width={space} height={bottom - top} className="chart-hover" />}
          {shown.map(({ date, pnl }) => (
            <rect key={date} x={center(date) - width / 2} y={Math.min(y(pnl), y(0))}
              width={width} height={Math.max(1, Math.abs(y(pnl) - y(0)))} rx={Math.min(3, width / 4)} className={pnl < 0 ? "chart-loss" : "chart-gain"} />
          ))}
          {/* 얇은 막대도 가리키기 쉽게 그날 칸 전체 높이를 마우스·포커스 영역으로 쓴다. */}
          {shown.map(({ date, pnl }) => (
            <rect key={date} x={center(date) - space / 2} y={top} width={space} height={bottom - top} className="chart-hit"
              tabIndex={0} aria-label={`${date} ${signedWon(pnl)}`}
              onPointerEnter={() => setHovered(date)} onFocus={() => setHovered(date)} onBlur={() => setHovered(null)} />
          ))}
          {labels.map(({ value, at, anchor }) => <text key={anchor} x={at} y={193} textAnchor={anchor}>{value.slice(5).replace("-", ".")}</text>)}
        </svg>
        {hover && (
          <div className="chart-tooltip" aria-hidden="true" style={{
            left: `${center(hover.date) / 6}%`,
            top: `${y(Math.max(0, hover.pnl)) / 1.96}%`,
            transform: `translate(${center(hover.date) < 120 ? "0" : center(hover.date) > 480 ? "-100%" : "-50%"}, calc(-100% - 6px))`,
          }}>
            <span>{hover.date.replace(/-/g, ".")}</span>
            <strong className={`tone-${tone(hover.pnl)}`}>{signedWon(hover.pnl)}</strong>
          </div>
        )}
        </div>
      ) : <p className="empty-state">선택한 기간에 거래 일지가 없습니다.</p>}
      {noTradeDays > 0 && (
        <p className="dashboard-caption">거래 없는 날 {noTradeDays}일 · {noTrade.map(([why, n]) => `${why} ${n}`).join(" · ")}</p>
      )}
    </Card>
  );
}
