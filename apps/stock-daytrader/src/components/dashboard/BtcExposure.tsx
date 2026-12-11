import { useEffect, useState } from "react";
import { api } from "../../api";
import { marketFormat } from "../../market";
import type { DashboardView, Market, Position } from "../../types";
import { StatCard } from "../common/StatCard";

// shortcut: 비트코인 ETF 배율을 종목 코드로 정했다, 매핑 종목을 바꾸면 여기도 고친다.
const etfLeverage: Record<string, number> = { BITX: 2, SBIT: -2 };

/** 업비트 BTC 평가액(원)과 비트코인 ETF 평가액(달러)에 배율을 곱한 합산 BTC 방향 노출 */
export function btcExposure(upbit: Position[] | null, etf: Position[] | null, fxKrw: number | null | undefined) {
  const spot = (upbit ?? []).filter((p) => p.code === "KRW-BTC").reduce((sum, p) => sum + p.eval_krw, 0);
  const etfUsd = (etf ?? []).reduce((sum, p) => sum + p.eval_krw * (etfLeverage[p.code] ?? 0), 0);
  return { spot, etfUsd, totalKrw: fxKrw ? spot + etfUsd * fxKrw : null };
}

/** 비트코인 탭 맨 위에 두 엔진(업비트·ETF)의 BTC 노출을 함께 보인다. 보고 있지 않은 엔진은 대시보드를 따로 읽는다. */
export function BtcExposure({ market, dashboard }: { market: Market; dashboard: DashboardView }) {
  const other: Market = market === "Btc" ? "BtcUs" : "Btc";
  const [otherView, setOtherView] = useState<DashboardView | null>(null);
  useEffect(() => {
    let active = true;
    api.getDashboard(other, "Live").then((view) => { if (active) setOtherView(view); }, () => { if (active) setOtherView(null); });
    return () => { active = false; };
  }, [other, dashboard]);
  const [upbit, etf] = market === "Btc" ? [dashboard, otherView] : [otherView, dashboard];
  const { spot, etfUsd, totalKrw } = btcExposure(upbit?.positions ?? null, etf?.positions ?? null, etf?.fx_krw);
  const won = marketFormat("Btc").signedMoney;
  const usd = marketFormat("BtcUs").signedMoney;
  return (
    <StatCard label="BTC 합산 노출" value={totalKrw === null ? "—" : `≈ ${won(totalKrw)}`}
      detail={`업비트 ${won(spot)} · ETF ${usd(etfUsd)} (BITX ×2, SBIT ×−2)${totalKrw === null ? " · 환율을 몰라 합산 생략" : ""}`} />
  );
}
