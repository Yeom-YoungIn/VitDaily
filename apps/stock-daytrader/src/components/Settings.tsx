import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Settings as S } from "../types";

const field = "w-full rounded bg-slate-800 px-2 py-1";

export default function Settings({ onBack }: { onBack: () => void }) {
  const [s, setS] = useState<S | null>(null);
  const [orig, setOrig] = useState<S | null>(null);
  const [key, setKey] = useState("");
  const [secret, setSecret] = useState("");
  const [acct, setAcct] = useState("");
  const [msg, setMsg] = useState("");

  useEffect(() => {
    invoke<S>("get_settings").then((v) => { setS(v); setOrig(v); }, (e) => setMsg(String(e)));
  }, []);
  if (!s || !orig) return <p className="p-6">{msg || "불러오는 중…"}</p>;

  const num = (set: (x: S, n: number) => void) => (e: React.ChangeEvent<HTMLInputElement>) => {
    const next = structuredClone(s);
    set(next, Number(e.target.value));
    setS(next);
  };
  const row = (label: string, value: number, onChange: (e: React.ChangeEvent<HTMLInputElement>) => void, step = "any") => (
    <label className="block">{label}<input className={field} type="number" step={step} value={value} onChange={onChange} /></label>
  );

  const save = async () => {
    if (s.mode === "Live" && orig.mode !== "Live" && !window.confirm("실전 모드는 실제 돈으로 주문합니다. 재시작 후 적용됩니다. 실전으로 바꿀까요?")) return;
    try {
      const credsFilled = key || secret || acct;
      if (credsFilled) await invoke("save_kis_credentials", { mode: s.mode, appKey: key, appSecret: secret, accountNo: acct });
      await invoke("save_settings", { settings: s });
      setKey(""); setSecret(""); setAcct("");
      const restart = credsFilled || s.mode !== orig.mode; // 시작할 때만 읽는다
      setOrig(s);
      setMsg(restart ? "저장했습니다. 재시작 후 적용됩니다" : "저장했습니다");
    } catch (e) {
      setMsg(String(e));
    }
  };

  return (
    <div className="mx-auto max-w-xl space-y-3 p-4">
      <button className="underline" onClick={onBack}>← 돌아가기</button>
      <h1 className="text-lg font-bold">설정</h1>
      <label className="block">모드
        <select className={field} value={s.mode} onChange={(e) => setS({ ...s, mode: e.target.value as S["mode"] })}>
          <option value="Paper">모의</option>
          <option value="Live">실전</option>
        </select>
      </label>
      {row("하루 투입금(원, 0 = 거래 안 함)", s.daily_budget_krw, num((x, n) => (x.daily_budget_krw = n)), "1")}
      {row("최소 득표율(0~1)", s.vote.min_share, num((x, n) => (x.vote.min_share = n)))}
      {row("거래별 손절(%)", s.risk.per_trade_stop_pct, num((x, n) => (x.risk.per_trade_stop_pct = n)))}
      {row("일일 손실 한도(%)", s.risk.daily_loss_pct, num((x, n) => (x.risk.daily_loss_pct = n)))}
      {row("월 누적 손실 한도(%)", s.risk.monthly_loss_pct, num((x, n) => (x.risk.monthly_loss_pct = n)))}
      {row("하루 진입 최대 횟수", s.risk.max_entries_per_day, num((x, n) => (x.risk.max_entries_per_day = n)), "1")}
      <fieldset className="space-y-2 rounded border border-slate-600 p-3">
        <legend className="px-1">KIS 자격증명 (키체인 저장, 바꿀 때만 입력)</legend>
        <label className="block">앱 키<input className={field} type="password" autoComplete="off" value={key} onChange={(e) => setKey(e.target.value)} /></label>
        <label className="block">앱 시크릿<input className={field} type="password" autoComplete="off" value={secret} onChange={(e) => setSecret(e.target.value)} /></label>
        <label className="block">계좌번호 (12345678-01)<input className={field} value={acct} onChange={(e) => setAcct(e.target.value)} /></label>
      </fieldset>
      <button className="rounded bg-slate-600 px-4 py-2" onClick={() => void save()}>저장</button>
      {msg && <p role="status">{msg}</p>}
    </div>
  );
}
