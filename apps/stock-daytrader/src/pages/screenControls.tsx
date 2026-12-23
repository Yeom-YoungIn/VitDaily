import { createContext, useContext, useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { errorText } from "../api";
import { marketDate, shiftDate } from "../clock";
import { useMarket } from "../market";
import type { Market } from "../types";

export type DateRange = { from: string; to: string };

export function todayRange(market: Market): DateRange {
  const today = marketDate(market);
  return { from: today, to: today };
}

type DataState<T> = { key: string; data?: T; error?: string };

/** 상단 새로고침·⌘R을 누를 때마다 늘어나는 값. 바뀌면 화면 데이터를 다시 받는다. */
export const RefreshTick = createContext(0);

export function useScreenData<T>(key: string, load: () => Promise<T>, interval?: number) {
  const [state, setState] = useState<DataState<T>>({ key });
  const tick = useContext(RefreshTick);
  const loadRef = useRef(load);
  useEffect(() => { loadRef.current = load; }, [load]);

  useEffect(() => {
    let active = true;
    let timer: number | undefined;
    async function refresh() {
      try {
        const data = await loadRef.current();
        if (active) setState({ key, data });
      } catch (error) {
        if (active) setState({ key, error: errorText(error) });
      } finally {
        if (active && interval) timer = window.setTimeout(refresh, interval);
      }
    }
    void refresh();
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [key, interval, tick]);

  return state.key === key ? state : { key };
}

export const shares = (value: number | string) => typeof value === "string" ? value : number(value);
export const number = (value: number) => value.toLocaleString("ko-KR", { maximumFractionDigits: 0 });
export const won = (value: number) => `${number(value)}원`;
export const signedWon = (value: number) => `${Math.round(value) > 0 ? "+" : ""}${won(value)}`;
export const signedPct = (value: number) => `${value >= 0.005 ? "+" : ""}${value.toFixed(2)}%`;
export const tone = (value: number) => value > 0 ? "gain" : value < 0 ? "loss" : "neutral";

export function formatAt(at: string, includeDate: boolean, seconds = false) {
  const time = at.slice(11, seconds ? 19 : 16);
  return includeDate ? `${at.slice(0, 10).replace(/-/g, ".")} ${time}` : time;
}

export function Glyph({ name }: { name: "down" | "left" | "right" | "download" | "search" }) {
  const paths = {
    down: "m6 9 6 6 6-6",
    left: "m15 6-6 6 6 6",
    right: "m9 6 6 6-6 6",
    download: "M12 4v15m-5-5 5 5 5-5",
    search: "m21 21-5-5 M18 10.5a7.5 7.5 0 1 1-15 0 7.5 7.5 0 0 1 15 0",
  };
  return <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={paths[name]} /></svg>;
}

export function RangeField({ range, onChange }: { range: DateRange; onChange: (range: DateRange) => void }) {
  const popup = useRef<HTMLDetailsElement>(null);
  const { market } = useMarket();
  const today = marketDate(market);
  const [draft, setDraft] = useState(range);
  const [month, setMonth] = useState(range.to.slice(0, 7));
  const valid = draft.from && draft.to;
  useEffect(() => {
    const outside = (event: PointerEvent) => {
      if (popup.current?.open && !popup.current.contains(event.target as Node)) popup.current.open = false;
    };
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, []);

  function apply(next: DateRange) {
    onChange(next);
    if (popup.current) {
      popup.current.open = false;
      popup.current.querySelector("summary")?.focus();
    }
  }
  // 첫 클릭은 시작일, 두 번째 클릭은 종료일(시작일보다 앞이면 서로 바꾼다).
  function pick(day: string) {
    if (!draft.from || draft.to) setDraft({ from: day, to: "" });
    else setDraft(day < draft.from ? { from: day, to: draft.from } : { from: draft.from, to: day });
  }
  return (
    <details ref={popup} className="screen-range" onKeyDown={(event) => {
      if (event.key === "Escape" && popup.current?.open) {
        popup.current.open = false;
        popup.current.querySelector("summary")?.focus();
      }
    }}>
      <summary className="screen-field" onClick={() => { setDraft(range); setMonth(range.to.slice(0, 7)); }}>
        <span>{range.from.replace(/-/g, ".")} ~ {range.to.replace(/-/g, ".")}</span>
        <Glyph name="down" />
      </summary>
      <div className="screen-range-popover" role="dialog" aria-label="조회 기간">
        <div className="screen-presets">
          <button type="button" onClick={() => apply({ from: today, to: today })}>오늘</button>
          <button type="button" onClick={() => apply({ from: shiftDate(today, -6), to: today })}>최근 7일</button>
          <button type="button" onClick={() => apply({ from: shiftDate(today, -29), to: today })}>최근 30일</button>
        </div>
        <Calendar month={month} onMonth={setMonth} max={today} onPick={pick}
          selected={(day) => day === draft.from || day === draft.to}
          between={(day) => !!draft.to && day > draft.from && day < draft.to} />
        <p className="screen-range-draft" aria-live="polite">
          {draft.from.replace(/-/g, ".")} ~ {draft.to ? draft.to.replace(/-/g, ".") : "종료일 선택"}
        </p>
        <button type="button" className="screen-range-apply" disabled={!valid} onClick={() => apply(draft)}>기간 적용</button>
      </div>
    </details>
  );
}

const weekdays = ["일", "월", "화", "수", "목", "금", "토"];

function weekday(date: string) {
  return new Date(`${date}T00:00:00Z`).getUTCDay();
}

/** 한 달 달력. max 이후 날짜는 고를 수 없다. */
function Calendar({ month, onMonth, max, selected, between, onPick }: {
  month: string; onMonth: (month: string) => void; max: string;
  selected: (day: string) => boolean; between?: (day: string) => boolean; onPick: (day: string) => void;
}) {
  const first = `${month}-01`;
  const lead = weekday(first);
  const prev = shiftDate(first, -1).slice(0, 7);
  const next = shiftDate(first, 31).slice(0, 7);
  const length = Number(shiftDate(`${next}-01`, -1).slice(8));
  const days = Array.from({ length }, (_, index) => shiftDate(first, index));
  const [year, monthNumber] = month.split("-").map(Number);
  return (
    <>
      <div className="screen-date-head">
        <strong aria-live="polite">{year}년 {monthNumber}월</strong>
        <button type="button" aria-label="이전 달" onClick={() => onMonth(prev)}><Glyph name="left" /></button>
        <button type="button" aria-label="다음 달" disabled={`${next}-01` > max} onClick={() => onMonth(next)}><Glyph name="right" /></button>
      </div>
      <div className="screen-date-grid">
        {weekdays.map((day) => <span key={day} className="screen-date-weekday">{day}</span>)}
        {lead > 0 && <span style={{ gridColumn: `span ${lead}` }} />}
        {days.map((day) => (
          <button key={day} type="button" className="screen-date-day" disabled={day > max}
            aria-pressed={selected(day)} aria-current={day === max ? "date" : undefined} aria-label={day}
            data-between={between?.(day) || undefined}
            onClick={() => onPick(day)}>
            {Number(day.slice(8))}
          </button>
        ))}
      </div>
    </>
  );
}

/** 하루를 고르는 달력 팝오버. max 이후 날짜는 고를 수 없다. */
export function DateField({ value, max, onChange, label }: { value: string; max: string; onChange: (date: string) => void; label: string }) {
  const popup = useRef<HTMLDetailsElement>(null);
  const [month, setMonth] = useState(value.slice(0, 7));

  function close() {
    if (!popup.current?.open) return;
    popup.current.open = false;
    popup.current.querySelector("summary")?.focus();
  }
  useEffect(() => {
    const outside = (event: PointerEvent) => {
      if (popup.current?.open && !popup.current.contains(event.target as Node)) popup.current.open = false;
    };
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, []);
  function pick(date: string) {
    onChange(date);
    close();
  }

  return (
    <details ref={popup} className="screen-date" onKeyDown={(event) => { if (event.key === "Escape") close(); }}>
      <summary className="screen-date-trigger" aria-label={`${label} ${value}`} onClick={() => setMonth(value.slice(0, 7))}>
        {value.replace(/-/g, ".")} <span className="screen-dim">({weekdays[weekday(value)]})</span>
        <Glyph name="down" />
      </summary>
      <div className="screen-date-popover" role="dialog" aria-label={label}>
        <Calendar month={month} onMonth={setMonth} max={max} selected={(day) => day === value} onPick={pick} />
        <button type="button" className="screen-date-today" disabled={value === max} onClick={() => pick(max)}>오늘로 이동</button>
      </div>
    </details>
  );
}

export function SearchField({ value, onChange, label }: { value: string; onChange: (value: string) => void; label: string }) {
  return (
    <label className="screen-search">
      <Glyph name="search" />
      <input type="search" className="screen-field" aria-label={label} placeholder={label} value={value} onChange={(event) => onChange(event.target.value)} />
    </label>
  );
}

const symbols: Record<string, [string, string]> = {
  "005930": ["S", "#1b2997"],
  "000660": ["SK", "#c44612"],
  "035420": ["N", "#007d3e"],
  "005380": ["H", "#173461"],
};

export function InstrumentLabel({ name, code }: { name: string; code: string }) {
  const [symbol, color] = symbols[code] ?? [(name || code).slice(0, 1), "var(--primary)"];
  return (
    <span className="screen-instrument">
      <span className="screen-symbol" style={{ backgroundColor: color }} aria-hidden="true">{symbol}</span>
      <strong title={name || code}>{name || code}</strong>
      {(name && name !== code) && <span className="screen-code">{code}</span>}
    </span>
  );
}

export function TableMessage({ columns, children, error }: { columns: number; children: ReactNode; error?: boolean }) {
  return <tr><td className="screen-table-message" colSpan={columns} role={error ? "alert" : "status"}>{children}</td></tr>;
}

export function downloadText(name: string, mime: string, content: string) {
  const url = URL.createObjectURL(new Blob([content], { type: mime }));
  const link = document.createElement("a");
  link.href = url;
  link.download = name;
  document.body.append(link);
  link.click();
  link.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 1_000);
}
