import { useState } from "react";
import { api } from "../api";
import { marketDate } from "../clock";
import { qtyUnit, useMarket } from "../market";
import { Card } from "../components/common/Card";
import { StatCard } from "../components/common/StatCard";
import type { Market, Mode, TradeRow } from "../types";
import { downloadText, formatAt, Glyph, InstrumentLabel, number, shares, RangeField, SearchField, TableMessage, todayRange, tone, useScreenData } from "./screenControls";
import "./screens.css";

const PAGE_SIZE = 20;
const REFRESH_MS = 30_000;
const columns = ["체결 시간", "종목", "구분", "수량", "체결가", "체결 금액", "실현 손익", "상태", "청산 사유"];

function csvCell(value: number | string | null) {
  if (typeof value === "number") return String(value);
  const text = value ?? "";
  const safeText = /^[\s]*[=+\-@]/.test(text) ? `'${text}` : text;
  return `"${safeText.replace(/"/g, '""')}"`;
}

function exportTrades(rows: TradeRow[], from: string, to: string) {
  const heading = [...columns.slice(0, 2), "종목코드", ...columns.slice(2)];
  const lines = rows.map((row) => [
    formatAt(row.at, true, true), row.name, row.code, row.side === "Buy" ? "매수" : "매도", row.qty,
    row.price, row.amount, row.realized_pnl, row.status, row.exit_reason ?? "",
  ].map(csvCell).join(","));
  downloadText(`거래내역_${from}_${to}.csv`, "text/csv;charset=utf-8", `\uFEFF${[heading.join(","), ...lines].join("\r\n")}`);
}

export default function Trades({ market, mode }: { market: Market; mode: Mode }) {
  const { money: won, signedMoney: signedWon } = useMarket();
  const [range, setRange] = useState(() => todayRange(market));
  const [side, setSide] = useState("");
  const [status, setStatus] = useState("");
  const [text, setText] = useState("");
  const [page, setPage] = useState(1);
  const today = marketDate(market);
  const todayOnly = range.from === today && range.to === today;
  const recent = useScreenData(`${market}/${mode}/${today}`, () => api.getTrades(market, mode, today, today), REFRESH_MS);
  const history = useScreenData(`${market}/${mode}/${range.from}/${range.to}`, async () => {
    if (todayOnly) return [];
    return api.getTrades(market, mode, range.from, range.to);
  }, todayOnly ? undefined : REFRESH_MS);
  const { data, error } = todayOnly ? recent : history;
  const current = recent.data;
  const buys = current?.filter((row) => row.side === "Buy");
  const sells = current?.filter((row) => row.side === "Sell");
  const pnl = sells && sells.every((row) => row.realized_pnl !== null)
    ? sells.reduce((sum, row) => sum + (row.realized_pnl ?? 0), 0)
    : null;
  const query = text.trim().toLowerCase();
  const rows = (data ?? []).filter((row) =>
    (!side || row.side === side) && (!status || row.status === status) &&
    (!query || row.name.toLowerCase().includes(query) || row.code.toLowerCase().includes(query)),
  ).sort((a, b) => b.at.localeCompare(a.at));
  const pageCount = Math.max(1, Math.ceil(rows.length / PAGE_SIZE));
  const shownPage = Math.min(page, pageCount);

  function reset() {
    setRange(todayRange(market));
    setSide("");
    setStatus("");
    setText("");
    setPage(1);
  }

  return (
    <div className="screen-data">
      <div className="stat-grid">
        <StatCard label="오늘의 거래" value={current ? `${number(current.length)}건` : "—"} detail={current ? `매수 ${buys?.length}건 · 매도 ${sells?.length}건` : recent.error ?? "불러오는 중"} />
        <StatCard label="총 매수 금액" value={buys ? won(buys.reduce((sum, row) => sum + row.amount, 0)) : "—"} detail="오늘 체결 기준" tone="gain" detailTone="gain" />
        <StatCard label="총 매도 금액" value={sells ? won(sells.reduce((sum, row) => sum + row.amount, 0)) : "—"} detail="오늘 체결 기준" tone="loss" detailTone="loss" />
        <StatCard label="실현 손익" value={pnl === null ? "—" : signedWon(pnl)} detail={current && pnl === null ? "매도 원가 확인 불가" : "수수료 반영(추정)"} tone={pnl === null ? "neutral" : tone(pnl)} detailTone={pnl === null ? "neutral" : tone(pnl)} />
      </div>
      <Card className="screen-panel">
        <div className="screen-panel-head">
          <h2>전체 거래 내역</h2>
          <button type="button" className="screen-link" disabled={!rows.length} onClick={() => exportTrades(rows, range.from, range.to)}>CSV 다운로드 <Glyph name="download" /></button>
        </div>
        <div className="screen-filters">
          <RangeField range={range} onChange={(next) => { setRange(next); setPage(1); }} />
          <label className="screen-select"><select className="screen-field" aria-label="매매 구분" value={side} onChange={(event) => { setSide(event.target.value); setPage(1); }}><option value="">전체 매매</option><option value="Buy">매수</option><option value="Sell">매도</option></select><Glyph name="down" /></label>
          <label className="screen-select"><select className="screen-field" aria-label="체결 상태" value={status} onChange={(event) => { setStatus(event.target.value); setPage(1); }}><option value="">전체 상태</option><option value="체결">체결</option></select><Glyph name="down" /></label>
          <SearchField value={text} onChange={(value) => { setText(value); setPage(1); }} label="종목명 또는 종목코드 검색" />
          <button type="button" className="screen-reset" onClick={reset}>초기화</button>
        </div>
        <div className="screen-table-head"><strong>총 {number(rows.length)}건</strong><span>최신순 <Glyph name="download" /></span></div>
        <div className="screen-table-scroll" tabIndex={0} role="region" aria-label="거래 내역 표">
          <table className="screen-table trades-table">
            <thead><tr>{columns.map((column, index) => <th key={column} scope="col" className={index >= 3 && index <= 6 ? "screen-numeric" : undefined}>{column}</th>)}</tr></thead>
            <tbody>
              {!rows.length && <TableMessage columns={columns.length} error={!!error}>{error ?? (data ? "조건에 맞는 거래 내역이 없습니다." : "거래 내역을 불러오는 중입니다.")}</TableMessage>}
              {rows.slice((shownPage - 1) * PAGE_SIZE, shownPage * PAGE_SIZE).map((row, index) => (
                <tr key={`${row.at}/${row.code}/${row.side}/${index}`}>
                  <td className="screen-dim">{formatAt(row.at, range.from !== range.to)}</td>
                  <td><InstrumentLabel name={row.name} code={row.code} /></td>
                  <td className={row.side === "Buy" ? "screen-gain" : "screen-loss"}><strong>{row.side === "Buy" ? "매수" : "매도"}</strong></td>
                  <td className="screen-numeric">{shares(row.qty)}{qtyUnit(market)}</td>
                  <td className="screen-numeric">{won(row.price)}</td>
                  <td className="screen-numeric"><strong>{won(row.amount)}</strong></td>
                  <td className={`screen-numeric ${row.realized_pnl === null ? "screen-dim" : `screen-${tone(row.realized_pnl)}`}`}>{row.realized_pnl === null ? "—" : signedWon(row.realized_pnl)}</td>
                  <td><span className="screen-pill screen-pill-success">{row.status}</span></td>
                  <td>{row.exit_reason ?? "—"}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        {rows.length > 0 && <nav className="screen-pagination" aria-label="거래 내역 페이지">
          <button type="button" aria-label="이전 페이지" disabled={shownPage <= 1} onClick={() => setPage(shownPage - 1)}><Glyph name="left" /></button>
          <span aria-current="page" aria-label={`${pageCount}페이지 중 ${shownPage}페이지`}>{shownPage}</span>
          <button type="button" aria-label="다음 페이지" disabled={shownPage >= pageCount} onClick={() => setPage(shownPage + 1)}><Glyph name="right" /></button>
        </nav>}
      </Card>
    </div>
  );
}
