import { useState } from "react";
import { api } from "../api";
import { kstDate, shiftDate } from "../clock";
import { Card } from "../components/common/Card";
import { StatCard } from "../components/common/StatCard";
import { MinuteChart } from "../components/dashboard/MinuteChart";
import { regimes } from "../components/dashboard/TradingPlan";
import type { Market, Mode, Retro as RetroData, RetroNote } from "../types";
import { DateField, Glyph, signedPct, signedWon, TableMessage, tone, useScreenData } from "./screenControls";
import "./screens.css";

function Note({ note }: { note: RetroNote }) {
  return (
    <Card className="screen-panel">
      <div className="screen-panel-head"><h2>{note.model}</h2><span className="screen-dim">{note.written_at.slice(0, 16).replace("T", " ")}</span></div>
      <p><strong>{note.summary}</strong></p>
      {note.judgment_review && <p><span className="screen-dim">판단</span> {note.judgment_review}</p>}
      {note.causes.map((cause) => <p key={cause.stage + cause.text}><span className="screen-dim">{cause.stage}</span> {cause.text}</p>)}
      {note.buy_reason && <p><span className="screen-dim">매수 이유</span> {note.buy_reason}</p>}
      {note.sell_reason && <p><span className="screen-dim">매도 이유</span> {note.sell_reason}</p>}
      {note.suggestions.length > 0 && <ul className="retro-suggestions">{note.suggestions.map((text) => <li key={text}>{text}</li>)}</ul>}
    </Card>
  );
}

const pnl = (value: number | null) => value == null ? <span className="screen-dim">—</span> : <span className={`tone-${tone(value)}`}>{signedWon(value)}</span>;

function Instruments({ retro }: { retro: RetroData }) {
  return (
    <Card className="screen-panel">
      <h2>세 종목 사후 결과</h2>
      <div className="screen-table-scroll" tabIndex={0} role="region" aria-label="세 종목 사후 결과 표">
        <table className="screen-table">
          <thead><tr><th scope="col">장 유형</th><th scope="col">종목</th><th scope="col" className="screen-numeric">전략대로</th><th scope="col" className="screen-numeric">시가 보유(15:15)</th></tr></thead>
          <tbody>
            {!retro.instruments.length && <TableMessage columns={4}>결과가 없습니다.</TableMessage>}
            {retro.instruments.map((o) => (
              <tr key={o.regime}>
                <td>{regimes[o.regime]}</td>
                <td>{o.name || o.code}</td>
                <td className="screen-numeric">{pnl(o.strategy_pnl_krw)}{o.strategy_exit && <span className="screen-dim"> {o.strategy_exit}</span>}</td>
                <td className="screen-numeric">{pnl(o.hold_pnl_krw)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </Card>
  );
}

function Issues({ retro }: { retro: RetroData }) {
  return (
    <Card className="screen-panel">
      <h2>운영 이슈</h2>
      <div className="screen-table-scroll" tabIndex={0} role="region" aria-label="운영 이슈 표">
        <table className="screen-table">
          <thead><tr><th scope="col">시각</th><th scope="col">수준</th><th scope="col">내용</th><th scope="col" className="screen-numeric">횟수</th></tr></thead>
          <tbody>
            {!retro.issues.length && <TableMessage columns={4}>경고·오류가 없었습니다.</TableMessage>}
            {retro.issues.map((i) => (
              <tr key={i.level + i.service + i.message}>
                <td>{i.first.slice(0, 5)}{i.last !== i.first && `~${i.last.slice(0, 5)}`}</td>
                <td>{i.level === "ERROR" ? "오류" : "경고"}</td>
                <td>{i.message}</td>
                <td className="screen-numeric">{i.count}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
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
  if (!retro.code && retro.rest === "NotTradingDay") return empty("휴장일입니다");
  const afterword = (
    <>
      <Instruments retro={retro} />
      <Issues retro={retro} />
      {notes.length ? notes.map((note) => <Note key={note.model} note={note} />) : (
        <Card className="screen-panel screen-state"><p role="status">아직 AI 회고가 없습니다. 장 마감 후 외부 작업이 작성합니다.</p></Card>
      )}
    </>
  );
  // 쉬는 날에도 세 종목 결과·운영 이슈는 "무엇을 샀어야 했나"를 보여 준다.
  if (!retro.code) {
    return <div className="screen-data">{nav}<Card className="screen-panel screen-state"><p role="status">이 날은 쉬는 판단이었습니다</p></Card>{afterword}</div>;
  }

  const { best, actual, midday } = retro;
  const middayGain = midday?.morning_kept_pnl_krw != null ? midday.actual_pnl_krw - midday.morning_kept_pnl_krw : null;
  const last = retro.bars[retro.bars.length - 1];
  const chart = {
    code: retro.code, name: retro.name, updated_at: last?.time ?? "00:00:00", bars: retro.bars, fills: retro.fills,
    lines: best ? [{ label: "참고: 최적 매수", price: best.buy_price }, { label: "참고: 최적 매도", price: best.sell_price }] : [],
  };

  return (
    <div className="screen-data">
      {nav}
      <div className="stat-grid">
        <StatCard label="실제 수익률" value={actual?.return_pct != null ? signedPct(actual.return_pct) : "—"} tone={actual?.return_pct != null ? tone(actual.return_pct) : "neutral"}
          detail={actual ? `손익 ${signedWon(actual.pnl_krw)}` : "실제 거래 없음"} />
        <StatCard label="정오 재계획 득실" value={middayGain != null ? signedWon(middayGain) : "—"} tone={middayGain != null ? tone(middayGain) : "neutral"}
          detail={!midday ? "정오 재계획 없음" : midday.morning_kept_pnl_krw == null ? "오전 계획 결과를 계산하지 못함" : `오전 유지 시 ${signedWon(midday.morning_kept_pnl_krw)} → 실제 ${signedWon(midday.actual_pnl_krw)}`} />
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
      {afterword}
    </div>
  );
}
