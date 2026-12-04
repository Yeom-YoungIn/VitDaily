import type { ChartView } from "../../types";
import { number, signedPct, tone, won } from "../../pages/screenControls";
import { Card } from "../common/Card";
import { tickStep } from "./chartScale";

const left = 48;
const right = 540;
const top = 12;
const bottom = 173;
const minutes = (time: string) => Number(time.slice(0, 2)) * 60 + Number(time.slice(3, 5));

/** 장 시간(분)과 축 눈금 시각. 기본은 국장 09:00–15:30. */
export interface ChartSession { open: number; close: number; hours: number[] }
const krSession: ChartSession = { open: 9 * 60, close: 15 * 60 + 30, hours: [9, 11, 13, 15] };

export function MinuteChart({ chart, session = krSession, money = won, hourLabel = (h: number) => `${h}시` }: {
  chart: ChartView | null;
  session?: ChartSession;
  money?: (value: number) => string;
  hourLabel?: (hour: number) => string;
}) {
  const { open, close, hours } = session;
  const x = (time: string) => left + (Math.min(Math.max(minutes(time), open), close) - open) / (close - open) * (right - left);
  const bars = chart?.bars ?? [];
  const heading = (
    <div className="dashboard-card-heading">
      <h2 className="card-heading">{chart ? `${chart.name || chart.code} 분봉` : "오늘 분봉"}</h2>
      {chart && <span className="dashboard-caption">마지막 갱신 {chart.updated_at.slice(0, 5)}</span>}
    </div>
  );
  if (!chart || bars.length === 0) {
    return (
      <Card className="dashboard-minute">
        {heading}
        <p className="empty-state">오늘 받은 분봉이 없습니다. 엔진이 꺼져 있거나 장 시작 전입니다.</p>
      </Card>
    );
  }

  const first = bars[0].open;
  const last = bars[bars.length - 1].close;
  const change = (last / first - 1) * 100;
  const prices = [...bars.map((b) => b.close), ...chart.lines.map((l) => l.price), ...chart.fills.map((f) => f.price)];
  const lowest = Math.min(...prices);
  const highest = Math.max(...prices);
  const step = tickStep(Math.max(highest - lowest, 1) / 3);
  const min = Math.floor(lowest / step) * step;
  const max = Math.max(min + step, Math.ceil(highest / step) * step);
  const ticks = Array.from({ length: Math.round((max - min) / step) + 1 }, (_, i) => min + i * step);
  const y = (price: number) => bottom - (price - min) / (max - min) * (bottom - top);
  const path = bars.map((b) => `${x(b.time).toFixed(1)},${y(b.close).toFixed(1)}`).join(" ");

  return (
    <Card className="dashboard-minute">
      {heading}
      <p className="dashboard-caption">{chart.code} · 현재가</p>
      <strong className="dashboard-pnl-total">{money(last)}</strong>
      <span className={`dashboard-caption tone-${tone(change)}`}>시가 대비 {signedPct(change)}</span>
      <svg className="dashboard-chart dashboard-minute-chart" viewBox="0 0 600 196" role="img"
        aria-label={`${chart.code} 오늘 분봉, 현재가 ${money(last)}, 시가 대비 ${signedPct(change)}`}>
        {ticks.map((tick) => <g key={tick}>
          <line x1={left} x2={right} y1={y(tick)} y2={y(tick)} className="chart-line" />
          <text x={left - 6} y={y(tick) + 4} textAnchor="end">{number(tick)}</text>
        </g>)}
        {chart.lines.map((l) => <g key={l.label} className={`minute-threshold minute-${l.label === "매수 기준" ? "buy" : l.label === "매도 기준" ? "sell" : "stop"}`}>
          <line x1={left} x2={right} y1={y(l.price)} y2={y(l.price)} />
          <text x={right + 4} y={y(l.price) + 4}>{l.label}</text>
          <title>{l.label} {money(l.price)}</title>
        </g>)}
        <polyline points={path} className={`minute-price minute-${tone(change)}`} />
        {chart.fills.map((f) => (
          <circle key={`${f.side}${f.time}`} cx={x(f.time)} cy={y(f.price)} r={5} className={f.side === "Buy" ? "chart-gain" : "chart-loss"}>
            <title>{f.side === "Buy" ? "매수" : "매도"} {f.time.slice(0, 5)} · {money(f.price)} × {number(f.qty)}주</title>
          </circle>
        ))}
        {hours.map((h) => <text key={h} x={x(`${String(h).padStart(2, "0")}:00`)} y={193} textAnchor="middle">{hourLabel(h)}</text>)}
      </svg>
    </Card>
  );
}
