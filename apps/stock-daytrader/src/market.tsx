import { createContext, useContext } from "react";
import type { Market } from "./types";

const wonText = (value: number) => `${value.toLocaleString("ko-KR", { maximumFractionDigits: 0 })}원`;
const usdText = (value: number) =>
  `${value < 0 ? "-" : ""}$${Math.abs(value).toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;

/** 선택한 시장의 통화 표기. 미장 원화 환산은 표시용이며 계산에 쓰지 않는다. */
export interface MarketFormat {
  market: Market;
  money: (value: number) => string;
  signedMoney: (value: number) => string;
  /** 미장이고 환율을 알 때만 "≈ ₩1,234,000" */
  approxKrw: (value: number) => string | null;
}

/** 미국 동부 시간·달러로 도는 시장 */
export const isUsZone = (market: Market) => market === "Us" || market === "BtcUs";
export const isBtc = (market: Market) => market === "Btc" || market === "BtcUs";
/** 모의 엔진이 있는 시장(국장 KIS, 업비트 가상 체결) */
export const hasPaper = (market: Market) => market === "Kr" || market === "Btc";

export function marketFormat(market: Market, fxKrw?: number | null): MarketFormat {
  const money = isUsZone(market) ? usdText : wonText;
  const unit = isUsZone(market) ? 0.005 : 0.5;
  return {
    market,
    money,
    signedMoney: (value) => `${value >= unit ? "+" : ""}${money(value)}`,
    approxKrw: (value) => isUsZone(market) && fxKrw ? `≈ ₩${Math.round(value * fxKrw).toLocaleString("ko-KR")}` : null,
  };
}

export const MarketContext = createContext<MarketFormat>(marketFormat("Kr"));
export const useMarket = () => useContext(MarketContext);
/** 수량 단위. 업비트는 BTC 개수다. */
export const qtyUnit = (market: Market) => market === "Btc" ? " BTC" : "주";
export const marketLabel = { Kr: "국장", Us: "미장", Btc: "비트코인", BtcUs: "비트코인 ETF" } as const;

/** 금액과 (미장이면) 원화 환산 한 줄 */
export function Money({ value, signed = false }: { value: number; signed?: boolean }) {
  const { money, signedMoney, approxKrw } = useMarket();
  const krw = approxKrw(value);
  return <>{signed ? signedMoney(value) : money(value)}{krw && <small className="money-krw">{krw}</small>}</>;
}
