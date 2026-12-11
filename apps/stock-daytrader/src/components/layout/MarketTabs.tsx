import type { Market } from "../../types";
import { isBtc } from "../../market";

/** 비트코인 탭은 업비트·ETF 두 엔진을 묶는다. 누르면 마지막에 본 비트코인 엔진(`btc`)으로 간다. */
export function MarketTabs({ market, btc, onMarket }: { market: Market; btc: Market; onMarket: (market: Market) => void }) {
  return (
    <div className="market-tabs" role="group" aria-label="시장">
      <button type="button" aria-pressed={market === "Kr"} onClick={() => onMarket("Kr")}>국장</button>
      <button type="button" aria-pressed={market === "Us"} onClick={() => onMarket("Us")}>미장</button>
      <button type="button" aria-pressed={isBtc(market)} onClick={() => onMarket(btc)}>비트코인</button>
    </div>
  );
}

/** 비트코인 탭 안의 엔진 전환(업비트 현물 / 토스 ETF) */
export function BtcEngineTabs({ market, onMarket }: { market: Market; onMarket: (market: Market) => void }) {
  return (
    <div className="mode-tabs" role="group" aria-label="비트코인 엔진">
      <button type="button" aria-pressed={market === "Btc"} onClick={() => onMarket("Btc")}>업비트</button>
      <button type="button" aria-pressed={market === "BtcUs"} onClick={() => onMarket("BtcUs")}>ETF</button>
    </div>
  );
}
