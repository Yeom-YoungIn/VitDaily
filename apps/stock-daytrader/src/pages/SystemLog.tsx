import { Fragment, useState } from "react";
import { api, isMock } from "../api";
import { marketDate } from "../clock";
import { Card } from "../components/common/Card";
import { StatCard } from "../components/common/StatCard";
import type { EventLevel, Market, Mode } from "../types";
import { isUsZone } from "../market";
import { downloadText, formatAt, Glyph, number, RangeField, SearchField, TableMessage, todayRange, useScreenData } from "./screenControls";
import "./screens.css";

const REFRESH_MS = 30_000;
const levels = ["INFO", "WARN", "ERROR"] as const;
const levelKeys = { INFO: "info", WARN: "warn", ERROR: "error" } as const;
const eventServices = ["Scheduler", "Strategy Engine", "Order Worker", "Market Data", "Broker API", "Trading Engine", "Health Check", "Storage"];
const displayedServices = [
  { service: "Order Worker", label: "주문 Worker" },
  { service: "Market Data", label: "시장 데이터 수집" },
  { service: "Scheduler", label: "스케줄러" },
  { service: "Storage", label: "로컬 저장소" },
];
const columns = ["발생 시각", "레벨", "서비스", "메시지", "상세"];

export default function SystemLog({ market, mode }: { market: Market; mode: Mode }) {
  const [range, setRange] = useState(() => todayRange(market));
  const [level, setLevel] = useState<EventLevel | "">("");
  const [service, setService] = useState("");
  const [text, setText] = useState("");
  const [expanded, setExpanded] = useState<string | null>(null);
  const { data, error } = useScreenData(`${market}/${mode}/${range.from}/${range.to}`, () => api.getSystemLog(market, mode, range.from, range.to), REFRESH_MS);
  const current = data?.today_counts;
  const status = data?.engine_status;
  const running = status === "Running";
  const failed = !!status && typeof status === "object" && "Failed" in status;
  const engineText = running ? "정상" : failed ? "시작 실패" : status === "Starting" ? "시작 중" : status === "Stopping" ? "정리 중" : status ? "중지" : "—";
  const broker = data?.services.find((row) => row.name === "Broker API");
  const latency = data?.api_latency_ms;
  const lastCheck = data?.events.find((event) => event.service === "Health Check" && event.at.slice(0, 10) === marketDate(market));
  const search = text.trim().toLowerCase();
  const events = (data?.events ?? []).filter((event) =>
    (!service || event.service === service) &&
    (!search || [event.message, event.detail, event.service].some((value) => value?.toLowerCase().includes(search))),
  ).sort((a, b) => Date.parse(b.at) - Date.parse(a.at));
  const visible = level ? events.filter((event) => event.level === level) : events;
  const serviceOptions = Array.from(new Set([...eventServices, ...(data?.events ?? []).map((event) => event.service)]));
  const includeDate = range.from !== range.to;

  function reset() {
    setRange(todayRange(market));
    setLevel("");
    setService("");
    setText("");
    setExpanded(null);
  }

  function exportLog() {
    const jsonLines = visible.map((event) => JSON.stringify(event)).join("\n");
    downloadText(`시스템로그_${range.from}_${range.to}.jsonl`, "application/jsonl;charset=utf-8", `${jsonLines}\n`);
  }

  return (
    <div className="screen-data">
      <div className="stat-grid">
        <StatCard label="시스템 상태" value={engineText} detail={error ?? (failed ? status.Failed : lastCheck ? `마지막 확인 ${formatAt(lastCheck.at, false, true)}` : "자동 거래 엔진")} tone={running ? "success" : failed ? "gain" : "neutral"} detailTone={running && lastCheck ? "success" : "muted"} />
        <StatCard label="증권사 API" value={broker?.ok === true ? "연결 정상" : broker?.ok === false ? "연결 실패" : "확인 대기"} detail={latency == null ? "응답 지연 미확인" : `${broker?.ok === false ? "마지막 응답 지연" : "응답 지연"} ${number(latency)}ms`} tone={broker?.ok === true ? "success" : broker?.ok === false ? "gain" : "neutral"} detailTone={broker?.ok === true ? "success" : "neutral"} />
        <StatCard label="오늘의 경고" value={current ? `${number(current.warn)}건` : "—"} detail={current?.warn ? "WARN · 확인 필요" : "WARN"} tone={current?.warn ? "warning" : "neutral"} detailTone={current?.warn ? "warning" : "neutral"} />
        <StatCard label="오늘의 오류" value={current ? `${number(current.error)}건` : "—"} detail={current?.error ? "ERROR · 확인 필요" : "ERROR"} tone={current?.error ? "gain" : "neutral"} detailTone={current?.error ? "gain" : "neutral"} />
      </div>
      <Card className="screen-panel screen-service-panel">
        <h2>서비스 상태</h2>
        <ul className="screen-services">
          {displayedServices.map(({ service: name, label }) => {
            const state = data?.services.find((row) => row.name === name);
            const stopped = state?.ok === false && name !== "Storage" && (status === "Off" || status === "Stopping");
            const availability = state?.ok === true ? "success" : state?.ok === false && !stopped ? "gain" : "dim";
            return (
              <li key={name} title={state?.detail ?? undefined}>
                <span className={`screen-dot screen-${availability}`} aria-hidden="true" />
                <strong>{label}</strong>
                <span className={`screen-service-status screen-${availability}`}>{state?.ok === true ? "정상" : stopped ? "중지" : state?.ok === false ? "오류" : "미확인"}</span>
              </li>
            );
          })}
        </ul>
      </Card>
      <Card className="screen-panel">
        <div className="screen-panel-head">
          <h2>이벤트 로그</h2>
          <button type="button" className="screen-link" disabled={!visible.length} onClick={exportLog}>로그 다운로드 <Glyph name="download" /></button>
        </div>
        <div className="screen-filters">
          <RangeField range={range} onChange={(next) => { setRange(next); setExpanded(null); }} />
          <label className="screen-select"><select className="screen-field" aria-label="이벤트 레벨" value={level} onChange={(event) => { setLevel(event.target.value as EventLevel | ""); setExpanded(null); }}><option value="">전체 레벨</option>{levels.map((value) => <option key={value}>{value}</option>)}</select><Glyph name="down" /></label>
          <label className="screen-select"><select className="screen-field" aria-label="이벤트 서비스" value={service} onChange={(event) => { setService(event.target.value); setExpanded(null); }}><option value="">전체 서비스</option>{serviceOptions.map((name) => <option key={name}>{name}</option>)}</select><Glyph name="down" /></label>
          <SearchField value={text} onChange={(value) => { setText(value); setExpanded(null); }} label="메시지 또는 이벤트 검색" />
          <button type="button" className="screen-reset" onClick={reset}>초기화</button>
        </div>
        <div className="screen-table-head screen-log-head">
          <div className="screen-levels" role="group" aria-label="레벨별 보기">
            {(["", ...levels] as const).map((value) => {
              const count = value ? (search || service ? events.filter((event) => event.level === value).length : data?.counts[levelKeys[value]] ?? 0) : events.length;
              return <button type="button" key={value} aria-pressed={level === value} onClick={() => { setLevel(value); setExpanded(null); }}>{value || "전체"} {number(count)}</button>;
            })}
          </div>
          <span>최신순 <Glyph name="download" /></span>
        </div>
        <div className="screen-table-scroll" tabIndex={0} role="region" aria-label="이벤트 로그 표">
          <table className="screen-table log-table">
            <thead><tr>{columns.map((column) => <th key={column} scope="col">{column}</th>)}</tr></thead>
            <tbody>
              {!visible.length && <TableMessage columns={columns.length} error={!!error}>{error ?? (data ? "조건에 맞는 이벤트가 없습니다." : "이벤트 로그를 불러오는 중입니다.")}</TableMessage>}
              {visible.map((event, index) => {
                const key = `${event.at}/${event.service}/${event.message}/${index}`;
                const open = key === expanded;
                return (
                  <Fragment key={key}>
                    <tr>
                      <td className="screen-dim">{formatAt(event.at, includeDate, true)}</td>
                      <td><span className={`screen-pill screen-pill-${event.level.toLowerCase()}`}>{event.level}</span></td>
                      <td><strong>{event.service}</strong></td>
                      <td className="screen-log-message">{event.message}</td>
                      <td><button type="button" className="screen-link" aria-expanded={open} aria-controls={open ? `event-detail-${index}` : undefined} onClick={() => setExpanded(open ? null : key)}>{open ? "닫기" : "보기"} <Glyph name={open ? "down" : "right"} /></button></td>
                    </tr>
                    {open && <tr><td id={`event-detail-${index}`} colSpan={columns.length} className="screen-event-detail"><strong>{formatAt(event.at, true, true)} {isUsZone(market) ? "ET" : "KST"}</strong><p>{event.detail ?? event.message}</p></td></tr>}
                  </Fragment>
                );
              })}
            </tbody>
          </table>
        </div>
        <div className="screen-footer screen-log-footer"><span>모든 시간은 KST 기준입니다.</span><span>{number(visible.length)}개 이벤트{isMock ? " · 예시 로그" : ""}</span></div>
      </Card>
    </div>
  );
}
