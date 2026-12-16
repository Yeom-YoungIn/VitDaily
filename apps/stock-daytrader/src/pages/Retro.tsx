import { useState, type ReactNode } from "react";
import { api } from "../api";
import { marketDate, shiftDate } from "../clock";
import { Badge } from "../components/common/Badge";
import { Card } from "../components/common/Card";
import { StatCard } from "../components/common/StatCard";
import { marketChartProps, MinuteChart } from "../components/dashboard/MinuteChart";
import { regimes } from "../components/dashboard/TradingPlan";
import type { JudgmentPick, Market, Mode, ModeSummary, Regime, Retro as RetroData, RetroNote, RetroSegment } from "../types";
import { useMarket } from "../market";
import { DateField, Glyph, signedPct, TableMessage, tone, useScreenData } from "./screenControls";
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
      {note.suggestions.length > 0 && <ul className="retro-suggestions">{note.suggestions.map((text) => <Suggestion key={text} text={text} />)}</ul>}
    </Card>
  );
}

// 회고 프롬프트가 붙이는 [제안]/[관찰] 머리말. 없으면 옛 회고라 kind가 null이다.
function splitSuggestion(text: string): { kind: "제안" | "관찰" | null; body: string } {
  const m = /^\[(제안|관찰)\]\s*/.exec(text);
  return m ? { kind: m[1] as "제안" | "관찰", body: text.slice(m[0].length) } : { kind: null, body: text };
}

function SuggestionItem({ kind, body, models }: { kind: "제안" | "관찰" | null; body: string; models?: string[] }) {
  return (
    <li className={kind === "관찰" ? "screen-dim" : undefined}>
      {kind && <Badge tone={kind === "제안" ? "primary" : "muted"}>{kind}</Badge>} {body}
      {models && <span className="screen-dim"> · {models.join(", ")}</span>}
    </li>
  );
}

function Suggestion({ text }: { text: string }) {
  return <SuggestionItem {...splitSuggestion(text)} />;
}

const STAGES = ["판단", "종목", "전략", "주문"];

/** 정해진 네 단계를 앞에, 회고가 그 밖의 단계 이름을 쓰면 뒤에 붙인다. */
function stagesOf(notes: RetroNote[]) {
  const extra = notes.flatMap((n) => n.causes.map((c) => c.stage)).filter((st) => !STAGES.includes(st));
  return [...STAGES, ...new Set(extra)];
}

/** 모델별 회고를 원인 단계와 제안·관찰로 묶는다. 원문은 접어 둔다. */
function NotesSection({ notes }: { notes: RetroNote[] }) {
  if (!notes.length) {
    return <Card className="screen-panel screen-state"><p role="status">아직 AI 회고가 없습니다. 장 마감 후 외부 작업이 작성합니다.</p></Card>;
  }
  const groups = stagesOf(notes).map((stage) => ({
    stage,
    items: notes.flatMap((n) => n.causes.filter((c) => c.stage === stage).map((c) => ({ model: n.model, text: c.text }))),
  })).filter((g) => g.items.length);
  const merged = new Map<string, { kind: "제안" | "관찰" | null; body: string; models: string[] }>();
  for (const n of notes) {
    for (const text of n.suggestions) {
      const { kind, body } = splitSuggestion(text);
      const key = `${kind}|${body}`;
      const entry = merged.get(key) ?? { kind, body, models: [] };
      if (!entry.models.includes(n.model)) entry.models.push(n.model);
      merged.set(key, entry);
    }
  }
  const order = { 제안: 0, 관찰: 2 } as const;
  const suggestions = [...merged.values()].sort((a, b) => (a.kind ? order[a.kind] : 1) - (b.kind ? order[b.kind] : 1));
  const summarized = groups.length > 0 || suggestions.length > 0;
  return (
    <>
      {summarized && (
        <Card className="screen-panel">
          <h2>AI 회고 종합 <span className="screen-dim">모델 {notes.length}개</span></h2>
          <div className="retro-stage">
            <h3>요약</h3>
            {notes.map((n) => <p key={n.model}><Badge tone="muted">{n.model}</Badge> {n.summary}</p>)}
          </div>
          {groups.map((g) => (
            <div key={g.stage} className="retro-stage">
              <h3>{g.stage} <span className="screen-dim">{new Set(g.items.map((i) => i.model)).size}/{notes.length} 모델</span></h3>
              {g.items.map((i) => <p key={i.model + i.text}><Badge tone="muted">{i.model}</Badge> {i.text}</p>)}
            </div>
          ))}
          {suggestions.length > 0 && (
            <div className="retro-stage">
              <h3>제안 · 관찰</h3>
              <ul className="retro-suggestions">{suggestions.map((sg) => <SuggestionItem key={sg.kind + sg.body} {...sg} />)}</ul>
            </div>
          )}
        </Card>
      )}
      <details className="retro-raw" open={!summarized}>
        <summary>모델별 회고 원문 ({notes.length})</summary>
        {notes.map((note) => <Note key={note.model} note={note} />)}
      </details>
    </>
  );
}

function ModeCompare({ modes }: { modes: ModeSummary[] }) {
  if (modes.length !== 2) return null;
  const rows: [string, (m: ModeSummary) => ReactNode][] = [
    ["오전 계획", (m) => m.morning],
    ["정오", (m) => m.midday ?? "—"],
    ["체결", (m) => m.buys + m.sells ? `매수 ${m.buys} · 매도 ${m.sells}` : "없음"],
    ["실현 손익", (m) => <Pnl value={m.realized_pnl_krw} />],
    ["주문 실패", (m) => m.order_failures ? <span className="tone-warning">{m.order_failures}{m.top_failure && ` (${m.top_failure})`}</span> : "0"],
    ["종료", (m) => m.exit ?? "—"],
  ];
  return (
    <Card className="screen-panel">
      <h2>모의 vs 실전</h2>
      <div className="screen-table-scroll" tabIndex={0} role="region" aria-label="모의 실전 비교 표">
        <table className="screen-table">
          <thead><tr><th scope="col">항목</th><th scope="col">모의</th><th scope="col">실전</th></tr></thead>
          <tbody>
            {rows.map(([label, cell]) => <tr key={label}><td>{label}</td><td>{cell(modes[0])}</td><td>{cell(modes[1])}</td></tr>)}
          </tbody>
        </table>
      </div>
    </Card>
  );
}

const regimeLabel = (r: Regime | null) => r ? regimes[r] : "—";
// 맞음·틀림은 손익 색(빨강·파랑)과 섞이지 않게 성공·경고 색을 쓴다.
const hitMark = (hit: boolean | null) => hit == null ? <span className="screen-dim">—</span> : <Badge tone={hit ? "success" : "warning"}>{hit ? "맞음" : "틀림"}</Badge>;

function PickTable({ title, picks, decision, actual, replanActual }: { title: string; picks: JudgmentPick[]; decision: string; actual: Regime | null; replanActual?: Regime | null }) {
  const scored = picks.filter((p) => p.hit != null);
  const replan = replanActual !== undefined;
  const columns = replan ? 5 : 4;
  return (
    <div className="retro-picks">
      <div className="screen-panel-head">
        <h3>{title}</h3>
        <span className="screen-dim">{decision} → 실제 {regimeLabel(actual)}{scored.length > 0 && ` · ${scored.filter((p) => p.hit).length}/${scored.length} 적중`}{replan && ` · 재판단→종가 ${regimeLabel(replanActual ?? null)}`}</span>
      </div>
      <div className="screen-table-scroll" tabIndex={0} role="region" aria-label={`${title} 판단 표`}>
        <table className="screen-table">
          <thead><tr><th scope="col">모델</th><th scope="col">판단</th><th scope="col" className="screen-numeric">확신도</th><th scope="col">결과</th>{replan && <th scope="col">재판단→종가</th>}</tr></thead>
          <tbody>
            {!picks.length && <TableMessage columns={columns}>판단이 없습니다.</TableMessage>}
            {picks.map((p) => (
              <tr key={p.model}>
                <td>{p.model}</td>
                <td>{regimes[p.regime]}</td>
                <td className="screen-numeric">{p.confidence != null ? p.confidence.toFixed(2) : "—"}</td>
                <td>{hitMark(p.hit)}</td>
                {replan && <td>{hitMark(p.replan_hit)}</td>}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  );
}

function Scoring({ retro }: { retro: RetroData }) {
  const s = retro.scoring;
  const sidewaysRest = typeof retro.rest === "object" && retro.rest !== null && "SidewaysVote" in retro.rest;
  return (
    <Card className="screen-panel">
      <h2>판단 채점</h2>
      <PickTable title="오전 (시가→종가)" picks={s.morning} decision={sidewaysRest ? "횡보 판단으로 쉼" : s.morning_decision ? `${regimes[s.morning_decision]} 거래` : "쉼"} actual={s.actual} />
      {(s.midday.length > 0 || s.midday_actual) && (
        <PickTable title="정오 (정오→종가)" picks={s.midday} decision={s.midday_outcome ?? "재계획 없음"} actual={s.midday_actual} replanActual={s.replan_actual} />
      )}
    </Card>
  );
}

function Pnl({ value }: { value: number | null }) {
  const { signedMoney } = useMarket();
  return value == null ? <span className="screen-dim">—</span> : <span className={`tone-${tone(value)}`}>{signedMoney(value)}</span>;
}

function Shadow({ retro }: { retro: RetroData }) {
  if (!retro.shadow?.length) return null;
  const percent = (v: number | null) => v == null ? "—" : (100 * v).toFixed(1) + "%";
  return (
    <Card className="screen-panel">
      <h2>국내 전략 모의 비교</h2>
      <p className="screen-dim">각 구간 시작부터 청산까지 미보유 상태로 따로 계산합니다. 수수료와 슬리피지를 반영하며 분봉이 부족하면 —로 표시합니다.</p>
      {retro.shadow.map((s) => {
        const rows: [string, number | null][] = [
          ["선택 장세의 현재 전략", s.baseline],
          [`확률 차이 ${(100 * s.min_gap).toFixed(1)}%p 미만 관망`, s.filtered_pnl],
        ];
        if (s.rest_pnl != null) rows.push(["오후 횡보 관망", s.rest_pnl], ["첫 진입만", s.single_pnl],
          [`첫 진입 후 최대 ${s.hold_minutes}분 보유`, s.timed_pnl]);
        if (s.one_x_pnl != null || s.two_x_pnl != null) rows.push(["상승 전략 · KODEX 200", s.one_x_pnl], ["상승 전략 · KODEX 레버리지", s.two_x_pnl]);
        return (
          <section key={String(s.afternoon)} className="retro-picks">
            <h3>{s.afternoon ? "재계획부터" : "개장부터"} · {regimeLabel(s.regime)}</h3>
            <p>채점 기준 지수 {s.score_index?.toFixed(2) ?? "—"} · 구간 시작 지수 {s.execution_index?.toFixed(2) ?? "—"} · {s.close_time}까지 지수 등락률 {s.execution_return_pct == null ? "—" : signedPct(s.execution_return_pct)}</p>
            <p>득표율 {percent(s.vote_share)} · 평균 예측 확률 {percent(s.probability)} ({s.forecasts}개) · 다른 방향 최고 확률과의 차이 {s.gap == null ? "—" : (100 * s.gap).toFixed(1) + "%p"}</p>
            <table className="screen-table">
              <thead><tr><th>비교 조건</th><th className="screen-numeric">모의 손익</th></tr></thead>
              <tbody>{rows.map(([label, value]) => <tr key={label}><td>{label}</td><td className="screen-numeric"><Pnl value={value} /></td></tr>)}</tbody>
            </table>
            {s.models.length > 0 && <details>
              <summary>모델별 모의 손익과 기여도</summary>
              <p className="screen-dim">기여도는 전체 단순 과반수 전략 손익에서 해당 모델을 뺀 과반수 전략 손익을 뺀 값입니다. 과반 미달은 관망으로 계산합니다.</p>
              <div className="screen-table-scroll"><table className="screen-table">
                <thead><tr><th>모델</th><th className="screen-numeric">단독 손익</th><th className="screen-numeric">기여도</th></tr></thead>
                <tbody>{s.models.map((m) => <tr key={m.model}><td>{m.model}</td><td className="screen-numeric"><Pnl value={m.pnl} /></td><td className="screen-numeric"><Pnl value={m.contribution} /></td></tr>)}</tbody>
              </table></div>
            </details>}
          </section>
        );
      })}
    </Card>
  );
}

function Instruments({ retro }: { retro: RetroData }) {
  return (
    <Card className="screen-panel">
      <h2>세 종목 사후 결과</h2>
      <div className="screen-table-scroll" tabIndex={0} role="region" aria-label="세 종목 사후 결과 표">
        <table className="screen-table">
          <thead><tr><th scope="col">장 유형</th><th scope="col">종목</th><th scope="col" className="screen-numeric">전략대로</th><th scope="col" className="screen-numeric">시가 보유(강제 청산까지)</th></tr></thead>
          <tbody>
            {!retro.instruments.length && <TableMessage columns={4}>결과가 없습니다.</TableMessage>}
            {retro.instruments.map((o) => (
              <tr key={o.regime}>
                <td>{regimes[o.regime]}</td>
                <td>{o.name || o.code}</td>
                <td className="screen-numeric"><Pnl value={o.strategy_pnl_krw} />{o.strategy_exit && <span className="screen-dim"> {o.strategy_exit}</span>}</td>
                <td className="screen-numeric"><Pnl value={o.hold_pnl_krw} /></td>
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

function Segment({ segment: s, market }: { segment: RetroSegment; market: Market }) {
  const { money } = useMarket();
  if (!s.bars.length) return <Card className="screen-panel screen-state"><p role="status">분봉은 장 마감 후에 저장됩니다.</p></Card>;
  const { best } = s;
  const chart = {
    code: s.code, name: s.label ? `${s.label} · ${s.name || s.code}` : s.name, updated_at: s.bars[s.bars.length - 1].time, bars: s.bars, fills: s.fills,
    lines: best ? [{ label: "참고: 최적 매수", price: best.buy_price }, { label: "참고: 최적 매도", price: best.sell_price }] : [],
  };
  return (
    <>
      {/* dashboard-minute의 grid-area가 이 그리드를 깨뜨려 div로 감싼다. */}
      <div><MinuteChart chart={chart} money={money} {...marketChartProps(market)} /></div>
      <Card className="screen-panel">
        <h2>{s.label && `${s.label} `}규칙 결과</h2>
        <p>{s.actual ? <>실제 매수 {s.actual.entry_time.slice(0, 5)} {money(s.actual.entry_price)}{s.actual.exit_time && s.actual.exit_price != null ? ` → 매도 ${s.actual.exit_time.slice(0, 5)} ${money(s.actual.exit_price)}` : " → 미청산"}{s.actual.return_pct != null && ` (${signedPct(s.actual.return_pct)})`}{s.actual.exit_reason && ` · ${s.actual.exit_reason}`}</> : <span className="screen-dim">실제 거래 없음</span>}</p>
        {best && <p className="screen-dim">참고: 최적 매수 {best.buy_time.slice(0, 5)} {money(best.buy_price)} → 최적 매도 {best.sell_time.slice(0, 5)} {money(best.sell_price)} ({signedPct(best.return_pct)}){s.missed_pct != null && ` · 놓친 수익률 ${s.missed_pct.toFixed(2)}%p`}</p>}
        <div className="screen-table-scroll" tabIndex={0} role="region" aria-label={`${s.label ? `${s.label} ` : ""}규칙 결과 표`}>
          <table className="screen-table">
            <thead><tr><th scope="col">규칙</th><th scope="col" className="screen-numeric">손익</th><th scope="col">청산 사유</th></tr></thead>
            <tbody>
              {!s.rules.length && <TableMessage columns={3}>규칙 결과가 없습니다.</TableMessage>}
              {s.rules.map((rule) => (
                <tr key={rule.label}>
                  <td>{rule.label}</td>
                  <td className="screen-numeric"><Pnl value={rule.pnl_krw} /></td>
                  <td>{rule.exit_reason ?? <span className="screen-dim">—</span>}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </Card>
    </>
  );
}

const SEGMENT_TABS = ["오전", "오후"];

/** 통합 탭의 구간 요약. 구간이 없는 쪽(오전에 쉼)은 "쉼"으로 남긴다. */
function SegmentSummary({ segments }: { segments: RetroSegment[] }) {
  const pct = (v: number | null | undefined) => v != null ? signedPct(v) : "—";
  return (
    <Card className="screen-panel">
      <h2>구간 요약</h2>
      <div className="screen-table-scroll" tabIndex={0} role="region" aria-label="구간 요약 표">
        <table className="screen-table">
          <thead><tr><th scope="col">구간</th><th scope="col">종목</th><th scope="col" className="screen-numeric">실제 수익률</th><th scope="col" className="screen-numeric">최적 수익률</th><th scope="col" className="screen-numeric">놓친 수익률</th><th scope="col" className="screen-numeric">현재 규칙</th></tr></thead>
          <tbody>
            {SEGMENT_TABS.map((label) => {
              const s = segments.find((x) => x.label === label);
              if (!s) return <tr key={label}><td>{label}</td><td colSpan={5} className="screen-dim">쉼</td></tr>;
              return (
                <tr key={label}>
                  <td>{label}</td>
                  <td>{s.name || s.code} · {regimes[s.regime]}</td>
                  <td className="screen-numeric">{pct(s.actual?.return_pct)}</td>
                  <td className="screen-numeric">{pct(s.best?.return_pct)}</td>
                  <td className="screen-numeric">{s.missed_pct != null ? `${s.missed_pct.toFixed(2)}%p` : "—"}</td>
                  <td className="screen-numeric">{s.rules[0] ? <Pnl value={s.rules[0].pnl_krw} /> : "—"}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </Card>
  );
}

export default function Retro({ market, mode }: { market: Market; mode: Mode }) {
  const { signedMoney } = useMarket();
  const today = marketDate(market);
  const [date, setDate] = useState(today);
  const [tab, setTab] = useState("통합");
  const state = useScreenData(`${market}/${mode}/${date}`, () => api.getRetro(market, mode, date));

  const nav = (
    <div className="screen-panel-head">
      <button type="button" className="screen-link" onClick={() => setDate(shiftDate(date, -1))}><Glyph name="left" /> 이전 날</button>
      <DateField label="회고 날짜" value={date} max={today} onChange={setDate} />
      <button type="button" className="screen-link" disabled={date >= today} onClick={() => setDate(shiftDate(date, 1))}>다음 날 <Glyph name="right" /></button>
    </div>
  );
  const empty = (text: string, role: "status" | "alert" = "status") => (
    <div className="screen-data">{nav}<Card className="screen-panel screen-state"><p role={role}>{text}</p></Card></div>
  );

  if (state.error) return empty(state.error, "alert");
  if (!("data" in state)) return empty("회고를 불러오는 중입니다.");
  const view = state.data;
  if (!view) return empty("이 날은 거래 기록이 없습니다");
  const { retro, notes, modes } = view;
  if (!retro.segments.length && retro.rest === "NotTradingDay") return empty("휴장일입니다");
  const afterword = (
    <>
      <Scoring retro={retro} />
      <Shadow retro={retro} />
      <Instruments retro={retro} />
      <Issues retro={retro} />
      <NotesSection notes={notes} />
    </>
  );
  // 쉬는 날에도 세 종목 결과·운영 이슈는 "무엇을 샀어야 했나"를 보여 준다.
  if (!retro.segments.length) {
    return <div className="screen-data">{nav}<Card className="screen-panel screen-state"><p role="status">이 날은 쉬는 판단이었습니다</p></Card><ModeCompare modes={modes} />{afterword}</div>;
  }

  const { segments, midday } = retro;
  // actual.pnl_krw는 구간과 무관한 하루 전체 실현 손익이다.
  const actual = segments.find((s) => s.actual)?.actual ?? null;
  // 정오에 종목을 바꿨거나 오전에 쉰 날만 구간 label이 있어 탭으로 나눈다.
  const tabbed = segments.some((s) => s.label);
  const current = segments.find((s) => s.label === tab);
  const single = segments[0].actual?.return_pct;
  const middayGain = midday?.morning_kept_pnl_krw != null ? midday.actual_pnl_krw - midday.morning_kept_pnl_krw : null;
  const summary = (
    <>
      <div className="stat-grid">
        {tabbed ? (
          <StatCard label="실제 손익" value={actual ? signedMoney(actual.pnl_krw) : "—"} tone={actual ? tone(actual.pnl_krw) : "neutral"}
            detail={actual ? "하루 전체 실현 손익" : "실제 거래 없음"} />
        ) : (
          <StatCard label="실제 수익률" value={single != null ? signedPct(single) : "—"} tone={single != null ? tone(single) : "neutral"}
            detail={actual ? `손익 ${signedMoney(actual.pnl_krw)}` : "실제 거래 없음"} />
        )}
        <StatCard label="정오 재계획 득실" value={middayGain != null ? signedMoney(middayGain) : "—"} tone={middayGain != null ? tone(middayGain) : "neutral"}
          detail={!midday ? "정오 재계획 없음" : midday.morning_kept_pnl_krw == null ? "오전 계획 결과를 계산하지 못함" : `오전 유지 시 ${signedMoney(midday.morning_kept_pnl_krw)} → 실제 ${signedMoney(midday.actual_pnl_krw)}`} />
      </div>
      <ModeCompare modes={modes} />
    </>
  );

  if (!tabbed) {
    return <div className="screen-data">{nav}{summary}<Segment segment={segments[0]} market={market} />{afterword}</div>;
  }
  return (
    <div className="screen-data">
      {nav}
      <div className="mode-tabs retro-tabs" role="tablist" aria-label="회고 구간">
        {["통합", ...SEGMENT_TABS].map((t) => {
          const missing = t !== "통합" && !segments.some((s) => s.label === t);
          return (
            <button key={t} type="button" role="tab" aria-selected={(current?.label ?? "통합") === t} disabled={missing} onClick={() => setTab(t)}>
              {missing ? `${t} · 쉼` : t}
            </button>
          );
        })}
      </div>
      {current ? <Segment segment={current} market={market} /> : <>{summary}<SegmentSummary segments={segments} />{afterword}</>}
    </div>
  );
}
