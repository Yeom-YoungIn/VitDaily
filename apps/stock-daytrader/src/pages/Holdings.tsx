import { useState } from "react";
import { api, isMock } from "../api";
import { Card } from "../components/common/Card";
import { StatCard } from "../components/common/StatCard";
import type { Market, Mode } from "../types";
import { MarketContext, marketFormat, Money, qtyUnit } from "../market";

/** 자동매매와 무관한 보유분이 섞인 계좌의 총평가 범위 */
const accountLabel: Record<Market, string> = {
  Kr: "토스 계좌 총 평가 자산(국내 주식·원화)",
  Us: "토스 계좌 총 평가 자산(미국 주식·달러)",
  Btc: "업비트 계좌 총 평가 자산(원화·BTC)",
  BtcUs: "토스 계좌 총 평가 자산(미국 주식·달러)",
};
import { InstrumentLabel, number, shares, SearchField, signedPct, TableMessage, tone, useScreenData } from "./screenControls";
import "./screens.css";

const REFRESH_MS = 30_000;
const columns = ["종목", "보유 수량", "평균 매입가", "현재가", "평가 금액", "평가 손익", "수익률"];
const weightColors = ["var(--primary)", "var(--blue-1)", "var(--blue-2)", "var(--blue-3)"];

export default function Holdings({ market, mode }: { market: Market; mode: Mode }) {
  const [query, setQuery] = useState("");
  const { data, error } = useScreenData(`${market}/${mode}`, () => api.getHoldings(market, mode), REFRESH_MS);

  if (!data) {
    return (
      <Card className="screen-panel screen-state">
        <h2>{error === "엔진 꺼짐" ? "엔진 꺼짐" : error ? "잔고 조회 실패" : "잔고 확인 중"}</h2>
        <p role={error ? "alert" : "status"}>{error === "엔진 꺼짐" ? "설정에서 이 탭의 엔진을 켜면 보유 종목을 확인할 수 있어요." : error ?? "증권사 잔고를 불러오는 중입니다."}</p>
      </Card>
    );
  }

  const format = marketFormat(market, data.fx_krw);
  const { money: won, signedMoney: signedWon } = format;
  const positions = data.positions.filter((position) => Number(position.qty) > 0);
  const stockValue = positions.reduce((sum, position) => sum + position.eval_krw, 0);
  const cost = positions.reduce((sum, position) => sum + position.avg_price * Number(position.qty), 0);
  const pnl = stockValue - cost;
  // 미장 총 평가 자산은 토스 계좌 전체라 구성도 직접 보유분을 포함한 주식 평가금액으로 나눈다.
  const tossAccount = data.engine_only === true;
  const accountStock = tossAccount ? data.total_eval_krw - data.cash_krw : stockValue;
  const composition = accountStock + data.cash_krw;
  const compositionKnown = composition > 0 && accountStock >= 0 && data.cash_krw >= 0;
  const stockShare = compositionKnown ? 100 * accountStock / composition : null;
  const cashShare = stockShare === null ? null : 100 - stockShare;
  const term = query.trim().toLowerCase();
  const shown = positions.filter((position) => !term || `${position.name} ${position.code}`.toLowerCase().includes(term));
  const weighted = [...positions].sort((a, b) => b.eval_krw - a.eval_krw);
  const max = weighted[0]?.eval_krw ?? 0;
  const shareText = (share: number | null) => share === null ? "" : ` · ${share.toFixed(1)}%`;

  return (
    <MarketContext.Provider value={format}>
    <div className="screen-data">
      <div className="stat-grid">
        <StatCard label="보유 종목 평가금액" value={<Money value={stockValue} />} detail={`${number(positions.length)}개 종목 보유`} />
        <StatCard label="총 매입 금액" value={won(cost)} detail="보유 수량 기준" />
        <StatCard label="평가 손익" value={<Money value={pnl} signed />} detail="미실현 손익" tone={tone(pnl)} detailTone={tone(pnl)} />
        <StatCard label="평가 수익률" value={cost > 0 ? signedPct(100 * pnl / cost) : "—"} detail="총 매입 금액 대비" tone={tone(pnl)} detailTone={tone(pnl)} />
      </div>
      <div className="screen-holdings-charts">
        <Card className="screen-panel">
          <h2>자산 구성</h2>
          <div className="screen-total-label">{tossAccount ? accountLabel[market] : "총 평가 자산"}</div>
          <strong className="screen-total-amount"><Money value={data.total_eval_krw} /></strong>
          <div className="screen-composition" aria-hidden="true">
            {stockShare !== null && <span style={{ width: `${stockShare}%` }} />}
            {cashShare !== null && <span style={{ width: `${cashShare}%` }} />}
          </div>
          <div className="screen-composition-key">
            <div><span className="screen-dot screen-dot-blue" />{tossAccount ? "주식 평가금액(직접 보유 포함)" : "주식 평가금액"}<strong>{won(accountStock)}{shareText(stockShare)}</strong></div>
            <div><span className="screen-dot screen-dot-light" />예수금<strong>{won(data.cash_krw)}{shareText(cashShare)}</strong></div>
          </div>
        </Card>
        <Card className="screen-panel">
          <h2>보유 종목 비중</h2>
          <ul className="screen-weights">
            {weighted.map((position, index) => (
              <li key={position.code}>
                <strong>{position.name || position.code}</strong>
                <span className="screen-weight-track" aria-hidden="true"><span style={{ width: `${max > 0 ? Math.max(0, 88 * position.eval_krw / max) : 0}%`, backgroundColor: weightColors[Math.min(index, weightColors.length - 1)] }} /></span>
                <span>{stockValue > 0 ? `${(100 * position.eval_krw / stockValue).toFixed(1)}%` : "—"}</span>
              </li>
            ))}
          </ul>
          {!weighted.length && <p className="screen-dim">보유 종목이 없습니다.</p>}
        </Card>
      </div>
      <Card className="screen-panel">
        <div className="screen-panel-head screen-holdings-head">
          <div><h2>보유 종목</h2><p className="screen-dim">{number(shown.length)}개 종목</p></div>
          <SearchField value={query} onChange={setQuery} label="종목명 또는 종목코드 검색" />
        </div>
        <div className="screen-table-scroll" tabIndex={0} role="region" aria-label="보유 종목 표">
          <table className="screen-table holdings-table">
            <thead><tr>{columns.map((column, index) => <th key={column} scope="col" className={index ? "screen-numeric" : undefined}>{column}</th>)}</tr></thead>
            <tbody>
              {!shown.length && <TableMessage columns={columns.length}>{query.trim() ? "검색 결과가 없습니다." : "보유 종목이 없습니다."}</TableMessage>}
              {shown.map((position) => {
                const purchase = position.avg_price * Number(position.qty);
                const gain = position.eval_krw - purchase;
                return (
                  <tr key={position.code}>
                    <td><InstrumentLabel name={position.name} code={position.code} /></td>
                    <td className="screen-numeric">{shares(position.qty)}{qtyUnit(market)}</td>
                    <td className="screen-numeric">{won(position.avg_price)}</td>
                    <td className="screen-numeric">{won(position.current_price)}</td>
                    <td className="screen-numeric"><strong>{won(position.eval_krw)}</strong></td>
                    <td className={`screen-numeric screen-${tone(gain)}`}><strong>{signedWon(gain)}</strong></td>
                    <td className={`screen-numeric screen-${tone(gain)}`}><strong>{purchase > 0 ? signedPct(100 * gain / purchase) : "—"}</strong></td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
        {tossAccount && <p className="screen-footer">보유 종목은 자동매매가 산 수량만 보여줍니다. 직접 산 종목은 총 평가 자산에만 들어갑니다.</p>}
        {isMock && <p className="screen-footer">평가 금액은 예시 시세 기준입니다.</p>}
      </Card>
    </div>
    </MarketContext.Provider>
  );
}
