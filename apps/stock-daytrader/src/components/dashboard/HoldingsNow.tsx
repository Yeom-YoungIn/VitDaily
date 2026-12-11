import type { Position } from "../../types";
import { qtyUnit, useMarket } from "../../market";
import { InstrumentLabel, shares, signedPct, tone } from "../../pages/screenControls";
import { Card } from "../common/Card";

/** 보유 화면과 같은 30초 잔고 기준. 수익률은 평가금액 대비 매입금액이다. */
export function HoldingsNow({ positions, running }: { positions: Position[] | null; running: boolean }) {
  const { market, money, signedMoney } = useMarket();
  const empty = !running ? "엔진이 꺼져 있어 잔고를 알 수 없습니다." : positions === null ? "잔고를 확인하는 중입니다." : positions.length ? null : "보유 종목이 없습니다.";
  return (
    <Card className="dashboard-holdings">
      <h2 className="card-heading">보유 종목</h2>
      {empty ? <p className="empty-state">{empty}</p> : (
        <ul className="holdings-now">
          {positions!.map((p) => {
            const purchase = p.avg_price * Number(p.qty);
            const gain = p.eval_krw - purchase;
            return (
              <li key={p.code}>
                <div><InstrumentLabel name={p.name} code={p.code} /><span className="dashboard-caption">{shares(p.qty)}{qtyUnit(market)} · 평균 {money(p.avg_price)}</span></div>
                <div className="holdings-now-price">
                  <strong>{money(p.current_price)}</strong>
                  <span className={`tone-${tone(gain)}`}>{purchase > 0 ? signedPct(100 * gain / purchase) : "—"} ({signedMoney(gain)})</span>
                </div>
              </li>
            );
          })}
        </ul>
      )}
    </Card>
  );
}
