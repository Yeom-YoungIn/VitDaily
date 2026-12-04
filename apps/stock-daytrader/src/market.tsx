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

export function marketFormat(market: Market, fxKrw?: number | null): MarketFormat {
  const money = market === "Us" ? usdText : wonText;
  const unit = market === "Us" ? 0.005 : 0.5;
  return {
    market,
    money,
    signedMoney: (value) => `${value >= unit ? "+" : ""}${money(value)}`,
    approxKrw: (value) => market === "Us" && fxKrw ? `≈ ₩${Math.round(value * fxKrw).toLocaleString("ko-KR")}` : null,
  };
}

export const MarketContext = createContext<MarketFormat>(marketFormat("Kr"));
export const useMarket = () => useContext(MarketContext);
export const marketLabel = { Kr: "국장", Us: "미장" } as const;

/** 금액과 (미장이면) 원화 환산 한 줄 */
export function Money({ value, signed = false }: { value: number; signed?: boolean }) {
  const { money, signedMoney, approxKrw } = useMarket();
  const krw = approxKrw(value);
  return <>{signed ? signedMoney(value) : money(value)}{krw && <small className="money-krw">{krw}</small>}</>;
}
