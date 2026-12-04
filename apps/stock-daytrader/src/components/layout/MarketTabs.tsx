import type { Market } from "../../types";

export function MarketTabs({ market, onMarket }: { market: Market; onMarket: (market: Market) => void }) {
  return (
    <div className="market-tabs" role="group" aria-label="시장">
      <button type="button" aria-pressed={market === "Kr"} onClick={() => onMarket("Kr")}>국장</button>
      <button type="button" aria-pressed={market === "Us"} onClick={() => onMarket("Us")}>미장</button>
    </div>
  );
}
