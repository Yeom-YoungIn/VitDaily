import { Glyph } from "../../pages/screenControls";
import "../../pages/screens.css";
import { Button } from "../common/Button";
import { Icon } from "../layout/Icons";
import "./refreshControl.css";

const intervals = [5, 10, 20, 30, 60];
const storageKey = "autotrade.dashboard-refresh-seconds";

export function initialRefreshSeconds() {
  try {
    const saved = Number(localStorage.getItem(storageKey));
    return intervals.includes(saved) ? saved : 5;
  } catch {
    return 5;
  }
}

type Props = { seconds: number; onSeconds: (seconds: number) => void; loading: boolean; onRefresh: () => void };

export function RefreshControl({ seconds, onSeconds, loading, onRefresh }: Props) {
  return (
    <div className="refresh-control">
      {/* aria-disabled 로 두어 클릭 직후 키보드 포커스가 버튼에 남는다. */}
      <Button className={loading ? "refresh-loading" : ""} aria-label="지금 새로고침" aria-disabled={loading}
        onClick={() => { if (!loading) onRefresh(); }}>
        <Icon name="refresh" />
      </Button>
      <label className="screen-select">
        <select className="screen-field" aria-label="자동 갱신 주기" value={seconds} onChange={(event) => {
          const next = Number(event.target.value);
          onSeconds(next);
          try { localStorage.setItem(storageKey, String(next)); } catch { /* 저장이 막혀도 이번 실행에는 적용된다. */ }
        }}>
          {intervals.map((value) => <option key={value} value={value}>{value}초마다</option>)}
        </select>
        <Glyph name="down" />
      </label>
    </div>
  );
}
