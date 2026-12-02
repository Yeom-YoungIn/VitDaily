import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { DashboardView, Decision, Instrument, Mode, RestReason } from "../types";

const REGIME = { up: "상승", down: "하락", sideways: "횡보" } as const;
const REST: Record<string, string> = {
  NoJudgments: "판단 없음", Halted: "월 손실 정지", StoppedByUser: "사용자 중지",
  NotTradingDay: "휴장", StartedLate: "늦은 시작", NoBudget: "투입금 미설정", DataError: "데이터 오류",
};
const NAMES: Record<string, string> = { "122630": "KODEX 레버리지", "252670": "KODEX 200선물인버스2X", "069500": "KODEX 200" };

const restLabel = (r: RestReason) => (typeof r === "string" ? REST[r] : `득표 부족 ${Math.round(r.LowShare.share * 100)}%`);
const pct = (v: number | null) => (v === null ? "-" : `${v > 0 ? "+" : ""}${v.toFixed(1)}%`);
const tone = (v: number | null) => (v === null || v === 0 ? "" : v > 0 ? "text-red-400" : "text-blue-400"); // 한국식: 상승 빨강
const method = (i: Instrument) => (i.strategy === "OpenEntry" ? "시가 돌파" : "구간 반복");

function Plan({ decision }: { decision: Decision }) {
  if ("Rest" in decision) return <p>판단: 쉼 ({restLabel(decision.Rest.reason)})</p>;
  const t = decision.Trade;
  return <p>판단: {REGIME[t.regime]} (득표 {Math.round(t.share * 100)}%) 상위: {t.voters.join("·")}</p>;
}

// 엔진 탭은 Task 5에서 붙인다. 그 전까지는 모의 엔진만 보여 준다.
const MODE: Mode = "Paper";

export default function Dashboard({ onSettings }: { onSettings: () => void }) {
  const [v, setV] = useState<DashboardView | null>(null);
  const [err, setErr] = useState<string | null>(null);
  // 버튼 동작 실패(재개 거부 등)는 5초 갱신에 지워지지 않게 따로 둔다. 닫거나 다음 동작 때 지운다.
  const [actErr, setActErr] = useState<string | null>(null);

  const load = useCallback(() => {
    invoke<DashboardView>("get_dashboard", { mode: MODE }).then((d) => { setV(d); setErr(null); }, (e) => setErr(String(e)));
  }, []);
  useEffect(() => {
    load();
    const id = setInterval(load, 5000);
    return () => clearInterval(id);
  }, [load]);

  const act = (cmd: string) => {
    setActErr(null);
    return invoke(cmd, { mode: MODE }).then(load, (e) => setActErr(String(e)));
  };
  const resume = () => {
    if (window.confirm("정지를 해제합니다. 월 손실 한도는 지금 계좌 평가액부터 다시 계산합니다. 계속할까요?")) void act("resume_trading");
  };
  const resumeToday = () => {
    if (window.confirm("가장 최근 판단으로 투표해 오늘 거래를 다시 시작합니다. 계속할까요?")) void act("resume_trading_now");
  };
  const stop = () => {
    if (window.confirm("오늘 매매를 중지하고 보유분을 정리합니다. 계속할까요?")) void act("stop_today");
  };

  if (!v) return <p className="p-6">{err ?? "불러오는 중…"}</p>;
  const shown = v.running_mode ?? v.mode; // 실제 주문은 실행 중인 모드로 나간다
  const live = shown === "Live";
  const restart = v.running_mode !== null && v.running_mode !== v.mode;
  return (
    <div className="mx-auto max-w-xl space-y-4 p-4">
      <div className={`flex items-center justify-between rounded px-3 py-2 font-bold ${live ? "bg-red-600 text-white" : "bg-slate-700"}`}>
        <span>{live ? "실전" : "모의"}{restart && ` · 설정은 ${v.mode === "Live" ? "실전" : "모의"}, 재시작 필요`}</span>
        <button className="text-sm font-normal underline" onClick={onSettings}>설정</button>
      </div>
      {actErr && (
        <div role="alert" className="flex items-center justify-between rounded bg-amber-900 px-3 py-2 text-sm">
          <span>{actErr}</span>
          <button className="underline" onClick={() => setActErr(null)}>닫기</button>
        </div>
      )}
      {(err || v.last_error) && <p role="alert" className="rounded bg-amber-900 px-3 py-2 text-sm">{err ?? v.last_error}</p>}
      {v.halted && (
        <div role="alert" className="flex items-center justify-between rounded bg-amber-900 px-3 py-2 text-sm">
          <span>월 손실 한도로 정지됨 (해제하면 월 한도는 지금부터 다시 계산)</span>
          <button className="underline" onClick={resume}>정지 해제</button>
        </div>
      )}
      <section aria-label="계좌" className="flex justify-between">
        <span>총 금액(추정) {v.total_value_krw === null ? "-" : `${Math.round(v.total_value_krw).toLocaleString()}원`}</span>
        <span>이번 달 <b className={tone(v.month_return_pct)}>{pct(v.month_return_pct)}</b></span>
      </section>
      <section aria-label="오늘 계획" className="space-y-1 rounded border border-slate-600 p-3">
        <h2 className="font-bold">오늘 계획{v.today ? ` (${v.today.date.slice(5).replace("-", "/")})` : ""}</h2>
        {v.today ? (
          <>
            <Plan decision={v.today.decision} />
            {v.today.instrument && <p>종목: {NAMES[v.today.instrument.code] ?? v.today.instrument.code} / 방식: {method(v.today.instrument)}</p>}
            {v.today.reasons.length > 0 && <p>근거: {v.today.reasons.join(", ")}</p>}
            {v.today.afternoon && <p>오후: {v.today.afternoon}</p>}
            <div className="flex items-center justify-between pt-1">
              <span>상태: {v.today.status} <b className={tone(v.today.unrealized_pct)}>{v.today.unrealized_pct === null ? "" : pct(v.today.unrealized_pct)}</b></span>
              <span className="flex gap-2">
                {!live && (v.today.can_resume || v.today.resume_block) && (
                  <button
                    aria-label="거래 재개"
                    aria-describedby={v.today.resume_block ? "resume-block" : undefined}
                    className="rounded bg-emerald-700 px-3 py-1 disabled:opacity-50"
                    disabled={!v.today.can_resume}
                    onClick={resumeToday}
                  >
                    거래 재개
                  </button>
                )}
                <button aria-label="오늘 중지" className="rounded bg-slate-600 px-3 py-1" onClick={stop}>오늘 중지</button>
              </span>
            </div>
            {!live && v.today.resume_block && <p id="resume-block" className="text-right text-sm text-slate-400">재개 불가: {v.today.resume_block}</p>}
          </>
        ) : (
          <p className="text-slate-400">아직 오늘 계획이 없습니다</p>
        )}
      </section>
      <section aria-label="일별 수익">
        <h2 className="mb-1 font-bold">일별 수익</h2>
        {v.days.length === 0 ? (
          <p className="text-slate-400">기록이 없습니다</p>
        ) : (
          <ul className="space-y-1">
            {v.days.map((d) => (
              <li key={d.date} className="flex gap-3">
                <span>{d.date.slice(5).replace("-", "/")}</span>
                <span className={`w-16 ${tone(d.pnl_pct)}`}>{d.pnl_pct === null ? "쉼" : pct(d.pnl_pct)}</span>
                <span>{d.label}</span>
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
