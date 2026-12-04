import type { TodayTradesView } from "../../types";
import { useMarket } from "../../market";
import { Card } from "../common/Card";
import { tickLabel, tickStep } from "./chartScale";

const left = 30;
const right = 390;
const top = 12;
const bottom = 114;

export function TodayTrades({ trades }: { trades: TodayTradesView }) {
  const { money: won } = useMarket();
  const { buy_count, sell_count, buy_amount, sell_amount, hourly } = trades;
  const total = buy_amount + sell_amount;
  const buyShare = total ? buy_amount / total * 100 : 0;
  const sellShare = total ? 100 - buyShare : 0;
  const step = tickStep(Math.max(0, ...hourly.flatMap(({ buy, sell }) => [buy, sell])) / 3);
  const y = (amount: number) => bottom - amount / (step * 3) * (bottom - top);
  const group = (right - left) / Math.max(hourly.length, 1);
  const bar = Math.min(14, group * 0.27);

  return (
    <Card className="dashboard-today">
      <div className="dashboard-card-heading">
        <h2 className="card-heading">오늘의 거래</h2>
        <span className="dashboard-caption">{buy_count + sell_count}건 체결</span>
      </div>
      <div className="today-sides">
        <div><span><i className="today-dot today-buy" />매수 {buy_count}건</span><strong>{won(buy_amount)}</strong></div>
        <div><span><i className="today-dot today-sell" />매도 {sell_count}건</span><strong>{won(sell_amount)}</strong></div>
      </div>
      <div className="today-ratio" aria-label={`거래 금액 비중 매수 ${buyShare.toFixed(1)}%, 매도 ${sellShare.toFixed(1)}%`}>
        {buyShare > 0 && <span className="today-buy" style={{ flex: buyShare }} />}
        {sellShare > 0 && <span className="today-sell" style={{ flex: sellShare }} />}
      </div>
      <div className="today-ratio-labels">
        <span>{buyShare.toFixed(1)}%</span><span>{sellShare.toFixed(1)}%</span>
      </div>
      <h3>시간대별 거래 금액</h3>
      {hourly.length > 0 && (
        <svg className="dashboard-chart dashboard-hourly-chart" viewBox="0 0 390 134" role="img" aria-label="시간대별 매수·매도 거래 금액">
          {[0, step, step * 2, step * 3].map((amount) => (
            <g key={amount}>
              <line x1={left} x2={right} y1={y(amount)} y2={y(amount)} className="chart-line" />
              <text x={left - 6} y={y(amount) + 3} textAnchor="end">{tickLabel(amount)}</text>
            </g>
          ))}
          {hourly.map(({ hour, buy, sell }, index) => {
            const x = left + (index + 0.5) * group;
            const label = `${String(hour).padStart(2, "0")}시`;
            return (
              <g key={hour}>
                {buy > 0 && <rect x={x - bar - 1} y={y(buy)} width={bar} height={bottom - y(buy)} rx="2" className="chart-gain"><title>{label} 매수 {won(buy)}</title></rect>}
                {sell > 0 && <rect x={x + 1} y={y(sell)} width={bar} height={bottom - y(sell)} rx="2" className="chart-loss"><title>{label} 매도 {won(sell)}</title></rect>}
                <text x={x} y={131} textAnchor="middle">{label}</text>
              </g>
            );
          })}
        </svg>
      )}
    </Card>
  );
}
