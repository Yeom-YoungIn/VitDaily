import { api } from "../api";
import { Card } from "../components/common/Card";
import { StatCard } from "../components/common/StatCard";
import { regimes } from "../components/dashboard/TradingPlan";
import type { Market, Mode, ModelScore, Regime } from "../types";
import { number, TableMessage, useScreenData } from "./screenControls";
import "./screens.css";

const REFRESH_MS = 60_000;

const pct = (hits: number, total: number) => total ? `${Math.round(100 * hits / total)}%` : "—";

function Pick({ pick, actual }: { pick?: Regime | null; actual?: Regime | null }) {
  if (!pick) return <span className="screen-dim">—</span>;
  if (!actual) return <span>{regimes[pick]}</span>;
  // 빨강·파랑은 이 앱에서 상승·하락 색이라 적중 표시는 ✓ 와 흐림으로 한다.
  return pick === actual ? <strong>{regimes[pick]} ✓</strong> : <span className="screen-dim">{regimes[pick]}</span>;
}

function ScoreTable({ title, all, recent, window }: { title: string; all: ModelScore[]; recent: ModelScore[]; window: number }) {
  const columns = ["모델", "전체 적중", "전체 적중률", `최근 ${window}일 적중`, `최근 ${window}일 적중률`];
  return (
    <Card className="screen-panel">
      <h2>{title}</h2>
      <div className="screen-table-scroll" tabIndex={0} role="region" aria-label={`${title} 표`}>
        <table className="screen-table">
          <thead><tr>{columns.map((column, index) => <th key={column} scope="col" className={index ? "screen-numeric" : undefined}>{column}</th>)}</tr></thead>
          <tbody>
            {!all.length && <TableMessage columns={columns.length}>채점된 판단이 없습니다.</TableMessage>}
            {all.map((score) => {
              const last = recent.find((item) => item.model_id === score.model_id);
              return (
                <tr key={score.model_id}>
                  <td><strong>{score.model_id}</strong></td>
                  <td className="screen-numeric">{score.hits}/{score.total}</td>
                  <td className="screen-numeric"><strong>{pct(score.hits, score.total)}</strong></td>
                  <td className="screen-numeric">{last ? `${last.hits}/${last.total}` : "—"}</td>
                  <td className="screen-numeric">{last ? pct(last.hits, last.total) : "—"}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </Card>
  );
}

export default function Accuracy({ market, mode }: { market: Market; mode: Mode }) {
  const { data, error } = useScreenData(`${market}/${mode}`, () => api.getAccuracy(market, mode), REFRESH_MS);

  if (!data) {
    return (
      <Card className="screen-panel screen-state">
        <h2>{error ? "적중률 조회 실패" : "적중률 계산 중"}</h2>
        <p role={error ? "alert" : "status"}>{error ?? "매매 일지를 불러오는 중입니다."}</p>
      </Card>
    );
  }

  const best = data.morning[0];
  const ties = best ? data.morning.filter((score) => score.accuracy === best.accuracy).length : 0;
  const models = [...new Set(data.days.flatMap((day) => day.picks.map(([id]) => id)))].sort();
  const columns = ["날짜", ...models, "앙상블", "실제", "정오 판단", "정오 실제"];

  return (
    <div className="screen-data">
      {data.scored_days < data.window && <p className="notice" role="status">
        표본 부족(n={data.scored_days}) · 채점된 날이 {data.window}일보다 적어 아래 적중률은 아직 믿기 어렵습니다.
      </p>}
      <div className="stat-grid">
        <StatCard label="앙상블 적중률" value={pct(data.ensemble.hits, data.ensemble.total)}
          detail={data.days.some((day) => day.sideways_rest)
            ? `유효한 오전 예측 ${data.ensemble.hits}/${data.ensemble.total} · 쉰 날 ${number(data.rest_days)}일`
            : `거래한 날 ${data.ensemble.hits}/${data.ensemble.total} · 쉰 날 ${number(data.rest_days)}일 제외`} />
        <StatCard label="채점된 날" value={`${number(data.scored_days)}일`} detail={`채점 불가 ${number(data.unscored_days)}일`} />
        <StatCard label="최고 모델(오전 전체)" value={best ? pct(best.hits, best.total) : "—"}
          detail={best ? `${best.model_id}${ties > 1 ? ` 외 동률 ${ties - 1}개` : ""}` : "채점된 판단 없음"} />
      </div>
      <ScoreTable title="모델별 적중률 · 오전 판단" all={data.morning} recent={data.morning_recent} window={data.window} />
      <ScoreTable title="모델별 적중률 · 정오 판단" all={data.midday} recent={data.midday_recent} window={data.window} />
      <Card className="screen-panel">
        <h2>확신도 구간별 적중률</h2>
        <p className="screen-dim">오전 판단의 확신도 기준 · 구간은 하한 포함, 상한 미포함</p>
        <div className="screen-table-scroll" tabIndex={0} role="region" aria-label="확신도 구간별 적중률 표">
          <table className="screen-table">
            <thead><tr><th scope="col">확신도</th><th scope="col" className="screen-numeric">적중</th><th scope="col" className="screen-numeric">적중률</th></tr></thead>
            <tbody>
              {data.confidence.map((bucket) => (
                <tr key={bucket.label}>
                  <td>{bucket.label}</td>
                  <td className="screen-numeric">{bucket.hits}/{bucket.total}</td>
                  <td className="screen-numeric"><strong>{pct(bucket.hits, bucket.total)}</strong></td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </Card>
      <Card className="screen-panel">
        <h2>일별 판단</h2>
        <div className="screen-table-scroll" tabIndex={0} role="region" aria-label="일별 판단 표">
          <table className="screen-table">
            <thead><tr>{columns.map((column) => <th key={column} scope="col">{column}</th>)}</tr></thead>
            <tbody>
              {!data.days.length && <TableMessage columns={columns.length}>채점된 날이 없습니다.</TableMessage>}
              {data.days.map((day) => (
                <tr key={day.date}>
                  <td className="screen-dim">{day.date.replace(/-/g, ".")}</td>
                  {models.map((id) => <td key={id}><Pick pick={day.picks.find(([model]) => model === id)?.[1]} actual={day.actual} /></td>)}
                  <td>{day.decision ? <strong><Pick pick={day.decision} actual={day.actual} />{day.sideways_rest && " · 쉼"}</strong> : <span className="screen-dim">쉼</span>}</td>
                  <td><strong>{regimes[day.actual]}</strong></td>
                  <td>{day.midday_picks.length ? day.midday_picks.map(([id, pick], index) => (
                    <span key={id}>{index > 0 && " · "}{id} <Pick pick={pick} actual={day.midday_actual} /></span>
                  )) : <span className="screen-dim">—</span>}</td>
                  <td>{day.midday_actual ? regimes[day.midday_actual] : <span className="screen-dim">—</span>}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </Card>
    </div>
  );
}
