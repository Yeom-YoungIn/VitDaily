import type { Mode } from "../../types";

export function ModeTabs({ mode, onMode }: { mode: Mode; onMode: (mode: Mode) => void }) {
  return (
    <div className="mode-tabs" role="group" aria-label="조회 모드">
      <button type="button" aria-pressed={mode === "Paper"} onClick={() => onMode("Paper")}>모의 투자</button>
      <button type="button" aria-pressed={mode === "Live"} onClick={() => onMode("Live")}>실전 투자</button>
    </div>
  );
}
