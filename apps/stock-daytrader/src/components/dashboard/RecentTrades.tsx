import { marketDate } from "../../clock";
import { useMarket } from "../../market";
import type { TradeRow } from "../../types";
import { formatAt, InstrumentLabel, tone } from "../../pages/screenControls";
import { Card } from "../common/Card";

export function RecentTrades({ rows }: { rows: TradeRow[] }) {
  const { market, money, signedMoney } = useMarket();
  const today = marketDate(market);
  return (
    <Card className="dashboard-recent">
      <div className="dashboard-card-heading">
        <h2 className="card-heading">최근 거래 내역</h2>
        <span className="dashboard-caption">최근 {rows.length}건</span>
      </div>
      {rows.length ? (
        <ul className="recent-fills">
          {rows.map((row, index) => (
            <li key={`${row.at}-${row.code}-${index}`}>
              <div>
                <InstrumentLabel code={row.code} name={row.name} />
                <span className={`recent-time tone-${row.side === "Buy" ? "gain" : "loss"}`}>
                  {formatAt(row.at, !row.at.startsWith(today))} · {row.side === "Buy" ? "매수" : "매도"}
                </span>
              </div>
              <div>
                <strong>{money(row.amount)}</strong>
                <span className={`tone-${row.realized_pnl === null ? "muted" : tone(row.realized_pnl)}`}>
                  {row.realized_pnl === null ? (row.side === "Buy" ? "매수 체결" : "손익 미확인") : signedMoney(row.realized_pnl)}
                </span>
              </div>
            </li>
          ))}
        </ul>
      ) : <p className="empty-state">기록된 체결 내역이 없습니다.</p>}
    </Card>
  );
}
