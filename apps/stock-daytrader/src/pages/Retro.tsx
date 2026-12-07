import { useState } from "react";
import { api } from "../api";
import { kstDate, shiftDate } from "../clock";
import { Card } from "../components/common/Card";
import { StatCard } from "../components/common/StatCard";
import { MinuteChart } from "../components/dashboard/MinuteChart";
import type { Market, Mode, RetroNote } from "../types";
import { DateField, Glyph, signedPct, signedWon, TableMessage, tone, useScreenData } from "./screenControls";
import "./screens.css";

function Note({ note }: { note: RetroNote }) {
  return (
    <Card className="screen-panel">
      <div className="screen-panel-head"><h2>{note.model}</h2><span className="screen-dim">{note.written_at.slice(0, 16).replace("T", " ")}</span></div>
      <p><strong>{note.summary}</strong></p>
      <p><span className="screen-dim">매수 이유</span> {note.buy_reason}</p>
      <p><span className="screen-dim">매도 이유</span> {note.sell_reason}</p>
      {note.suggestions.length > 0 && <ul className="retro-suggestions">{note.suggestions.map((text) => <li key={text}>{text}</li>)}</ul>}
    </Card>
  );
}

export default function Retro({ market, mode }: { market: Market; mode: Mode }) {
  const today = kstDate();
  const [date, setDate] = useState(today);
  const state = useScreenData(`${market}/${mode}/${date}`, () => market === "Kr" ? api.getRetro(market, mode, date) : Promise.resolve(null));

  const nav = (
    <div className="screen-panel-head">
      <button type="button" className="screen-link" onClick={() => setDate(shiftDate(date, -1))}><Glyph name="left" /> 이전 날</button>
      <DateField label="회고 날짜" value={date} max={today} onChange={setDate} />
      <button type="button" className="screen-link" disabled={date >= today} onClick={() => setDate(shiftDate(date, 1))}>다음 날 <Glyph name="right" /></button>
    </div>
  );
  const empty = (text: string, role: "status" | "alert" = "status") => (
    <div className="screen-data">{market === "Kr" && nav}<Card className="screen-panel screen-state"><p role={role}>{text}</p></Card></div>
  );

  if (market !== "Kr") return empty("국장만 지원합니다");
  if (state.error) return empty(state.error, "alert");
  if (!("data" in state)) return empty("회고를 불러오는 중입니다.");
  const view = state.data;
  if (!view) return empty("이 날은 거래 기록이 없습니다");
  const { retro, notes } = view;
  if (!retro.code) return empty(retro.rest === "NotTradingDay" ? "휴장일입니다" : "이 날은 쉬는 판단이었습니다");

  const { best, actual } = retro;
  const last = retro.bars[retro.bars.length - 1];
  const chart = {
    code: retro.code, name: retro.name, updated_at: last?.time ?? "00:00:00", bars: retro.bars, fills: retro.fills,
    lines: best ? [{ label: "최적 매수", price: best.buy_price }, { label: "최적 매도", price: best.sell_price }] : [],
  };

  return (
    <div className="screen-data">
      {nav}
      <div className="stat-grid">
        <StatCard label="최적 수익률" value={best ? signedPct(best.return_pct) : "—"} tone={best ? tone(best.return_pct) : "neutral"}
          detail={best ? `${best.buy_time.slice(0, 5)} 매수 → ${best.sell_time.slice(0, 5)} 매도` : "최적 구간 없음"} />
        <StatCard label="실제 수익률" value={actual?.return_pct != null ? signedPct(actual.return_pct) : "—"} tone={actual?.return_pct != null ? tone(actual.return_pct) : "neutral"}
          detail={actual ? `손익 ${signedWon(actual.pnl_krw)}` : "실제 거래 없음"} />
        <StatCard label="놓친 수익" value={retro.missed_pct != null ? signedPct(retro.missed_pct) : "—"} detail="최적 수익률 - 실제 수익률" />
      </div>
      {!retro.bars.length ? (
        <Card className="screen-panel screen-state"><p role="status">분봉은 장 마감(15:30) 후에 저장됩니다.</p></Card>
      ) : (
        <>
        {/* dashboard-minute의 grid-area가 이 그리드를 깨뜨려 div로 감싼다. */}
        <div><MinuteChart chart={chart} /></div>
        <Card className="screen-panel">
          <h2>규칙 결과</h2>
          <div className="screen-table-scroll" tabIndex={0} role="region" aria-label="규칙 결과 표">
            <table className="screen-table">
              <thead><tr><th scope="col">규칙</th><th scope="col" className="screen-numeric">손익</th><th scope="col">청산 사유</th></tr></thead>
              <tbody>
                {!retro.rules.length && <TableMessage columns={3}>규칙 결과가 없습니다.</TableMessage>}
                {retro.rules.map((rule) => (
                  <tr key={rule.label}>
                    <td>{rule.label}</td>
                    <td className={`screen-numeric tone-${tone(rule.pnl_krw)}`}>{signedWon(rule.pnl_krw)}</td>
                    <td>{rule.exit_reason ?? <span className="screen-dim">—</span>}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </Card>
        </>
      )}
      {notes.length ? notes.map((note) => <Note key={note.model} note={note} />) : (
        <Card className="screen-panel screen-state"><p role="status">아직 AI 회고가 없습니다. 장 마감 후 외부 작업이 작성합니다.</p></Card>
      )}
    </div>
  );
}
