import { Fragment, useEffect, useState, type FormEvent } from "react";
import { api, errorText, isMock } from "../../api";
import { marketDate, marketTime } from "../../clock";
import { isBtc, isUsZone, marketFormat, marketLabel, qtyUnit } from "../../market";
import { loadTheme, saveTheme, type ThemePref } from "../../theme";
import type { EngineInfo, Market, Mode, Settings } from "../../types";
import { Badge } from "../common/Badge";
import { Button } from "../common/Button";
import { Modal } from "../common/Modal";
import { wonUnits } from "../../wonUnits";

const modes = ["Paper", "Live"] as const;
const markets = ["Kr", "Us", "Btc", "BtcUs"] as const;
const currency = { Kr: "원", Us: "달러", Btc: "원", BtcUs: "달러" };
const modeLabel = { Paper: "모의 투자", Live: "실전 투자" };
const modeKey = { Paper: "paper", Live: "live" } as const;
const blankCredentials = { key: "", secret: "", account: "" };
const blankToss = { id: "", secret: "", account: "" };
const blankUpbit = { access: "", secret: "" };
const tabs = [["basic", "기본 설정"], ["slack", "Slack"], ["keys", "API 키"]] as const;
const brokerLabel = { Kis: "한국투자증권", Toss: "토스증권", Upbit: "업비트" };
const orderLabel = { Market: "시장가", Limit: "지정가" };
/** 시장가는 증권사가 상한가 기준으로 주문가능금액을 묶는다. KRX는 2배 레버리지 ETF 가격제한폭을 60%로 안내한다. */
const marketReservePct = { normal: 30, leverage: 60 };
const themes: [ThemePref, string][] = [["light", "라이트"], ["dark", "다크"], ["system", "시스템"]];
const mappingFields = [["up", "상승"], ["down", "하락"], ["sideways", "횡보"]] as const;
/** 비트코인 엔진만 화면에서 고치는 판단 틀림 설정 */
const btcRiskFields = [
  ["invalidation_move_pct", "판단 틀림 기준 (%)", false],
  ["invalidation_confirm_bars", "판단 틀림 확인 분봉 수", true],
] as const;
const shadowFields = [
  ["shadow_hold_minutes", "회고 전용 · 보유 시간 (분)", true],
  ["shadow_min_gap", "회고 전용 · 최소 확률 차이 (0~1)", false],
] as const;
const riskFields = [
  ["per_trade_stop_pct", "거래별 손절 (%)", false],
  ["trailing_start_pct", "트레일링 익절 시작 (%)", false],
  ["trailing_pct", "트레일링 되돌림 (%)", false],
  ["daily_loss_pct", "일일 손실 한도 (%)", false],
  ["monthly_loss_pct", "월 누적 손실 한도 (%)", false],
  ["max_entries_per_day", "하루 최대 진입 횟수", true],
  ["buy_retry_cooldown_min", "잔액 부족·권한 거절 후 재시도 간격 (분)", true],
] as const;

/** 국장은 "1,234,567원 (123만 4,567원)", 미장은 "$1,000.00". */
function budgetText(market: Market, value: number) {
  const money = marketFormat(market).money(value);
  const units = market === "Kr" ? wonUnits(value) : null;
  return units ? `${money} (${units})` : money;
}

type Action = { market: Market; mode: Mode; enabled: boolean; detail: string };

function engineLabel(engine: EngineInfo) {
  if (!engine.has_keys) return "키 미등록";
  if (typeof engine.status === "object") return "연결 실패";
  return { Off: "꺼짐", Starting: "시작 중", Running: "실행 중", Stopping: "정리 중" }[engine.status];
}

function outsideSession(settings: Settings, market: Market) {
  const day = new Date(`${marketDate(market)}T00:00:00Z`).getUTCDay();
  const time = marketTime(market);
  const close = { Kr: settings.times, Us: settings.us.times, Btc: settings.btc.times, BtcUs: settings.btc_us.times }[market].day_close;
  const open = isUsZone(market) ? "09:30" : "09:00";
  // 업비트 엔진은 주말에도 돈다.
  return (market !== "Btc" && (day === 0 || day === 6)) || time < open || time >= close;
}

/** 백엔드(save_keeping_enabled)와 같이 켜짐 설정이거나 시작·실행·정리 중이면 국장 실전 증권사·주문 방식을 못 바꾼다. 꺼진 연결 실패는 허용. */
function krLiveLocked(engine: EngineInfo | undefined) {
  return !engine || engine.enabled || (typeof engine.status === "string" && engine.status !== "Off");
}

function engineSettings(settings: Settings, market: Market) {
  return { Kr: settings.engines, Us: settings.us.engines, Btc: settings.btc.engines, BtcUs: settings.btc_us.engines }[market];
}

function withEngines(settings: Settings, market: Market, engines: Settings["engines"]): Settings {
  switch (market) {
    case "Kr": return { ...settings, engines };
    case "Us": return { ...settings, us: { ...settings.us, engines } };
    case "Btc": return { ...settings, btc: { ...settings.btc, engines } };
    case "BtcUs": return { ...settings, btc_us: { ...settings.btc_us, engines } };
  }
}

function btcSettingsKey(market: Market) {
  return market === "BtcUs" ? "btc_us" : "btc";
}

export function SettingsModal({ mode, market, engines, onClose, onChanged }: {
  mode: Mode;
  market: Market;
  engines: EngineInfo[];
  onClose: () => void;
  onChanged: () => void;
}) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [credMode, setCredMode] = useState(mode);
  const [editMode, setEditMode] = useState(mode);
  const accountKey = market === "Us" ? "us_paper" : "btc_us_paper";
  const [credentials, setCredentials] = useState(blankCredentials);
  const [toss, setToss] = useState(blankToss);
  const [upbit, setUpbit] = useState(blankUpbit);
  const [webhook, setWebhook] = useState("");
  const [slackSet, setSlackSet] = useState<boolean | null>(null);
  const [confirm, setConfirm] = useState<Action | null>(null);
  const [pendingBroker, setPendingBroker] = useState<Settings["kr_live_broker"] | null>(null);
  /** 안내 금액은 기본 설정 탭의 저장 안 한 편집이 아니라 저장된 설정(`saved`)으로 계산한다. */
  const [pendingOrder, setPendingOrder] = useState<{ order: Settings["kr_live_order"]; saved: Settings } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [tab, setTab] = useState<typeof tabs[number][0]>("basic");
  const editEngineKey = modeKey[editMode];
  const mapping = settings && engineSettings(settings, market)[editEngineKey].mapping;

  useEffect(() => {
    let active = true;
    api.getSettings().then(
      (value) => { if (active) setSettings(value); },
      (cause: unknown) => { if (active) setLoadError(errorText(cause)); },
    );
    api.getSlackWebhookSet().then(
      (value) => { if (active) setSlackSet(value); },
      (cause: unknown) => { if (active) setError(errorText(cause)); },
    );
    return () => { active = false; };
  }, []);

  async function setEnabled(targetMarket: Market, target: Mode, enabled: boolean, confirmed = false) {
    setBusy(true);
    setError(null);
    setNote(null);
    const name = `${marketLabel[targetMarket]} ${modeLabel[target]}`;
    try {
      const warning = await api.setEngineEnabled(targetMarket, target, enabled, confirmed);
      setNote(warning ?? (enabled ? `${name} 엔진을 켰습니다.` : `${name} 엔진을 끄고 있습니다.`));
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setConfirm(null);
      setBusy(false);
      onChanged();
    }
  }

  async function requestToggle(engine: EngineInfo, enabled: boolean) {
    if (enabled && engine.mode === "Live") {
      setConfirm({
        market: engine.market, mode: engine.mode, enabled,
        detail: engine.market === "Btc"
          ? "등록된 업비트 계좌에 KRW-BTC 실제 주문이 나갈 수 있습니다. 직접 보유한 BTC는 건드리지 않고 자동매매가 산 수량만 사고팝니다. 앱을 다시 열면 실전 엔진이 자동으로 시작됩니다."
          : isUsZone(engine.market)
          ? `등록된 토스 계좌에 ${marketLabel[engine.market]} 실제 주문이 나갈 수 있습니다. 직접 보유한 종목은 건드리지 않고 자동매매가 산 수량만 사고팝니다. 앱을 다시 열면 실전 엔진이 자동으로 시작됩니다.`
          : `등록된 실전 계좌에 ${marketLabel[engine.market]} 실제 주문이 나갈 수 있습니다. 앱을 다시 열면 실전 엔진이 자동으로 시작됩니다.`,
      });
      return;
    }
    if (!enabled && engine.status === "Running" && settings && outsideSession(settings, engine.market)) {
      let warning: string | null = null;
      setBusy(true);
      setError(null);
      try {
        const balance = await api.getHoldings(engine.market, engine.mode);
        const held = balance.positions.filter(({ qty }) => Number(qty) > 0);
        if (held.length > 0) {
          warning = `보유분이 남아 있습니다. ${held.map(({ name, code, qty }) => `${name || code} ${qty}${qtyUnit(engine.market)}`).join(", ")}.`;
        }
      } catch {
        warning = "보유 종목을 확인할 수 없습니다.";
      } finally {
        setBusy(false);
      }
      if (warning) {
        setConfirm({
          market: engine.market, mode: engine.mode, enabled,
          detail: `${warning} 장 밖에서 끄면 다음 엔진 시작 시 이월분으로 정리합니다.`,
        });
        return;
      }
    }
    await setEnabled(engine.market, engine.mode, enabled);
  }

  function updateMapping(regime: typeof mappingFields[number][0], field: "code" | "name", value: string) {
    setSettings((current) => {
      if (!current) return current;
      const engines = engineSettings(current, market);
      const engine = engines[editEngineKey];
      const next = {
        ...engines,
        [editEngineKey]: {
          ...engine,
          mapping: { ...engine.mapping, [regime]: { ...engine.mapping[regime], [field]: value } },
        },
      };
      return withEngines(current, market, next);
    });
  }

  async function saveSettings(event: FormEvent) {
    event.preventDefault();
    if (!settings) return;
    setBusy(true);
    setNote(null);
    setError(null);
    try {
      await api.saveSettings(settings);
      setNote("저장했습니다. 다음 거래일부터 적용됩니다.");
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
      onChanged();
    }
  }

  /** 기본 설정 탭에서 저장 안 한 편집이 같이 저장되지 않게 저장된 설정을 다시 읽어 이 값만 바꾼다. */
  async function saveKrLive(patch: Pick<Settings, "kr_live_broker"> | Pick<Settings, "kr_live_order">, done: string) {
    setBusy(true);
    setNote(null);
    setError(null);
    try {
      const saved = await api.getSettings();
      await api.saveSettings({ ...saved, ...patch });
      setSettings((current) => current && { ...current, ...patch });
      setNote(done);
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setPendingBroker(null);
      setPendingOrder(null);
      setBusy(false);
      onChanged();
    }
  }

  async function requestOrderChange(order: Settings["kr_live_order"]) {
    setError(null);
    try {
      setPendingOrder({ order, saved: await api.getSettings() });
    } catch (cause) {
      setError(errorText(cause));
    }
  }

  async function saveCredentials(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setNote(null);
    setError(null);
    try {
      await api.saveKisCredentials(credMode, credentials.key, credentials.secret, credentials.account);
      setCredentials(blankCredentials);
      setNote("키를 저장했습니다. 엔진을 다시 켜면 적용됩니다.");
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
      onChanged();
    }
  }

  async function saveToss(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setNote(null);
    setError(null);
    try {
      await api.saveTossCredentials(toss.id, toss.secret, toss.account);
      setToss(blankToss);
      setNote("토스 키를 저장했습니다. 미장 엔진을 다시 켜면 적용됩니다.");
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
      onChanged();
    }
  }

  async function saveUpbit(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setNote(null);
    setError(null);
    try {
      await api.saveUpbitCredentials(upbit.access, upbit.secret);
      setUpbit(blankUpbit);
      setNote("업비트 키를 저장했습니다. 비트코인 엔진을 다시 켜면 적용됩니다.");
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
      onChanged();
    }
  }

  async function saveWebhook(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setNote(null);
    setError(null);
    try {
      await api.saveSlackWebhook(webhook);
      setNote(webhook.trim() ? "Slack 알림을 저장했습니다. 다음 알림부터 적용됩니다." : "Slack 알림을 껐습니다.");
      setWebhook("");
      setSlackSet(Boolean(webhook.trim()));
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
    }
  }

  async function sendSlackTest() {
    setBusy(true);
    setNote(null);
    setError(null);
    try {
      await api.sendSlackTest();
      setNote("Slack으로 테스트 알림을 보냈습니다.");
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <Modal title="설정" className="settings-modal" onClose={onClose} busy={busy}>
        {isMock && <p className="example-label settings-example">예시 데이터</p>}
        <div className="settings-content" aria-busy={busy}>
          {error && <p className="notice notice-error" role="alert">{error}</p>}
          {note && <p className="notice" role="status">{note}</p>}
          <div className="mode-tabs" role="tablist" aria-label="설정 분류">
            {tabs.map(([value, label]) => (
              <button key={value} type="button" role="tab" id={`settings-tab-${value}`} aria-controls={`settings-panel-${value}`} aria-selected={tab === value}
                onClick={() => { setTab(value); setError(null); setNote(null); }}>{label}</button>
            ))}
          </div>
          {tab === "basic" && <div className="settings-panel" role="tabpanel" id="settings-panel-basic" aria-labelledby="settings-tab-basic">
          <ThemeSection />
          <AutostartSection />
          <section aria-label="엔진 설정" className="settings-section">
            <h3>거래 엔진</h3>
            <p>엔진 켜기·끄기는 즉시 적용됩니다. 장중에 끄면 보유분을 정리한 뒤 종료합니다.</p>
            {markets.flatMap((targetMarket) => modes.map((target) => {
              const engine = engines.find((item) => item.market === targetMarket && item.mode === target);
              const waiting = engine?.status === "Starting" || engine?.status === "Stopping";
              const on = engine?.enabled || engine?.status === "Running";
              const failed = typeof engine?.status === "object" ? engine.status.Failed : null;
              return (
                <div className="engine-row" key={`${targetMarket}/${target}`}>
                  <div>
                    <div className="engine-name"><b>{marketLabel[targetMarket]} {modeLabel[target]}</b>{engine && <Badge tone={failed ? "warning" : engine.status === "Running" ? "success" : "muted"}>{engineLabel(engine)}</Badge>}</div>
                    {failed && <p className="engine-error">{failed}</p>}
                  </div>
                  <div className="engine-actions">
                    {failed && engine?.has_keys && on && <Button disabled={busy} onClick={() => void requestToggle(engine, true)}>다시 연결</Button>}
                    <Button
                      disabled={busy || !engine || waiting || (!on && !engine.has_keys)}
                      aria-label={`${marketLabel[targetMarket]} ${modeLabel[target]} 엔진 ${on ? "끄기" : "켜기"}`}
                      onClick={() => { if (engine) void requestToggle(engine, !on); }}
                    >
                      {on ? "끄기" : "켜기"}
                    </Button>
                  </div>
                </div>
              );
            }))}
          </section>
          {settings && mapping ? (
            <form onSubmit={saveSettings} className="settings-section">
              <h3>투입금과 위험 한도</h3>
              <p>다음 거래일부터 적용됩니다. 하루 투입금이 0원이면 신규 주문을 내지 않습니다.</p>
              <div className="mode-tabs" role="group" aria-label="편집할 엔진">
                {modes.map((target) => (
                  <button key={target} type="button" aria-pressed={editMode === target} onClick={() => setEditMode(target)}>{modeLabel[target]}</button>
                ))}
              </div>
              <p>위험 한도는 {marketLabel[market]} {modeLabel[editMode]} 설정을 바꿉니다.</p>
              <fieldset className="settings-fields" disabled={busy}>
                {!isBtc(market) && <label>
                  <input type="checkbox" checked={engineSettings(settings, market)[editEngineKey].rest_on_sideways ?? false}
                    onChange={(event) => {
                      const current = engineSettings(settings, market);
                      const next = { ...current, [editEngineKey]: { ...current[editEngineKey], rest_on_sideways: event.target.checked } };
                      setSettings(withEngines(settings, market, next));
                    }} />
                  횡보 판단이면 쉼 ({marketLabel[market]} {modeLabel[editMode]})
                </label>}
                <label>
                  <input type="checkbox" checked={engineSettings(settings, market)[editEngineKey].rest_on_weak_evidence}
                    onChange={(event) => {
                      const current = engineSettings(settings, market);
                      const next = { ...current, [editEngineKey]: { ...current[editEngineKey], rest_on_weak_evidence: event.target.checked } };
                      setSettings(withEngines(settings, market, next));
                    }} />
                  근거 약하면 쉼 ({marketLabel[market]} {modeLabel[editMode]})
                </label>
                {markets.flatMap((targetMarket) => modes.map((target) => {
                  const key = modeKey[target];
                  const current = engineSettings(settings, targetMarket);
                  const update = (value: number) => {
                    const next = { ...current, [key]: { ...current[key], daily_budget_krw: value } };
                    setSettings(withEngines(settings, targetMarket, next));
                  };
                  return <label key={`${targetMarket}/${target}`}>{marketLabel[targetMarket]} {modeLabel[target]} 하루 투입금 ({currency[targetMarket]})
                    <input className="field" type="number" min="0" step="1" required value={current[key].daily_budget_krw}
                      onChange={(event) => update(Number(event.target.value))} />
                    <small>{budgetText(targetMarket, current[key].daily_budget_krw)}</small>
                  </label>;
                }))}
                <label>{marketLabel[market]} {modeLabel[editMode]} 월 목표 수익률 (%)
                  <input className="field" type="number" min="0" step="any" required value={engineSettings(settings, market)[editEngineKey].monthly_target_pct}
                    onChange={(event) => {
                      const current = engineSettings(settings, market);
                      const next = { ...current, [editEngineKey]: { ...current[editEngineKey], monthly_target_pct: Number(event.target.value) } };
                      setSettings(withEngines(settings, market, next));
                    }} />
                  <small>대시보드에 달성도만 표시하며 매매에는 영향이 없습니다. 0이면 표시하지 않습니다.</small>
                </label>
                {market === "Kr" && editMode === "Live" && (
                  <label>실전 · 오후 횡보 최대 보유 시간 (분)
                    <input className="field" type="number" min="1" step="1" required value={settings.kr_afternoon_hold_minutes}
                      onChange={(event) => setSettings({ ...settings, kr_afternoon_hold_minutes: Number(event.target.value) })} />
                    <small>정오 재계획 후 첫 체결부터 계산합니다. 청산 후에는 오후 횡보에 다시 진입하지 않습니다.</small>
                  </label>
                )}
                {[...riskFields, ...(market === "Kr" ? shadowFields : []), ...(isBtc(market) ? btcRiskFields : [])].map(([key, label, integer]) => {
                  const engineKey = modeKey[editMode];
                  const current = engineSettings(settings, market);
                  const update = (value: number) => {
                    const next = { ...current, [engineKey]: { ...current[engineKey], risk: { ...current[engineKey].risk, [key]: value } } };
                    setSettings(withEngines(settings, market, next));
                  };
                  return <label key={key}>{label}
                    <input className="field" type="number" min={integer ? 1 : 0} max={key === "shadow_min_gap" ? 1 : undefined} step={integer ? 1 : "any"} required value={current[engineKey].risk[key]}
                      onChange={(event) => update(Number(event.target.value))} />
                    {key === "monthly_loss_pct" && market === "Kr" && editMode === "Live" && <small>
                      {settings.kr_live_broker === "Kis"
                        ? "이번 달 누적 손실이 하루 투입금의 이 비율에 닿으면 그날은 쉽니다. 계속 거래하려면 월 손실 한도(%)를 올리세요. 다음 계획에서 새 한도로 다시 판단합니다."
                        : "토스 국장 실전은 월 손실 한도를 검사하지 않습니다."}
                    </small>}
                  </label>;
                })}
                {market === "Us" && <>
                  <label>횡보 소수점 정리 시각 (미국 동부)
                    <input className="field" type="time" min="09:31" max="14:59" required value={settings.us.times.fractional_close}
                      onChange={(event) => setSettings({ ...settings, us: { ...settings.us, times: { ...settings.us.times, fractional_close: event.target.value } } })} />
                  </label>
                  <label>소수점 매수 여유율 (%)
                    <input className="field" type="number" min="0" step="any" required value={settings.us.fractional_buffer_pct}
                      onChange={(event) => setSettings({ ...settings, us: { ...settings.us, fractional_buffer_pct: Number(event.target.value) } })} />
                  </label>
                  <label>소수점 최소 매수 금액 (달러)
                    <input className="field" type="number" min="0.01" step="0.01" required value={settings.us.fractional_min_usd}
                      onChange={(event) => setSettings({ ...settings, us: { ...settings.us, fractional_min_usd: Number(event.target.value) } })} />
                  </label>
                </>}
                {isUsZone(market) && editMode === "Paper" && <>
                  <label>시작 가상 달러 (USD)
                    <input className="field" type="number" min="0" step="any" required value={settings[accountKey].cash_usd}
                      onChange={(event) => setSettings({ ...settings, [accountKey]: { ...settings[accountKey], cash_usd: Number(event.target.value) } })} />
                    <small>장부가 없을 때만 적용됩니다. 월 손실 한도는 가상 현금과 보유 종목 평가액의 합으로 계산합니다.</small>
                  </label>
                  <label>가상 체결 수수료율
                    <input className="field" type="number" min="0" step="any" required value={settings[accountKey].fee_rate}
                      onChange={(event) => setSettings({ ...settings, [accountKey]: { ...settings[accountKey], fee_rate: Number(event.target.value) } })} />
                    <small>매수·매도마다 적용합니다. 0.001은 0.1%입니다.</small>
                  </label>
                  {market === "Us" && <label>모의 지수 대용 종목 코드
                    <input className="field" required value={settings.us.paper_index_code}
                      onChange={(event) => setSettings({ ...settings, us: { ...settings.us, paper_index_code: event.target.value } })} />
                  </label>}
                </>}
                {market === "Us" && editMode === "Live" && <label>미장 월 손실 기준 금액 (달러)
                  <input className="field" type="number" min="0" step="any" required value={settings.us.monthly_base_usd}
                    onChange={(event) => setSettings({ ...settings, us: { ...settings.us, monthly_base_usd: Number(event.target.value) } })} />
                  <small>이번 달 자동매매 손익이 이 금액의 월 누적 손실 한도(%)에 닿으면 정지합니다. 0이면 거래하지 않습니다.</small>
                </label>}
                {isBtc(market) && <BtcFields mode={editMode} settings={settings} market={market} onChange={setSettings} />}
                <label>최소 득표율 (0~1)
                  <input className="field" type="number" min="0" max="1" step="any" required value={settings.vote.min_share}
                    onChange={(event) => setSettings({ ...settings, vote: { ...settings.vote, min_share: Number(event.target.value) } })} />
                </label>
              </fieldset>
              {market === "Btc" ? <p>업비트 엔진은 KRW-BTC만 사고, 하락·횡보 판단이면 쉽니다.</p> : <>
              <h3>{marketLabel[market]} {modeLabel[editMode]} 종목 매핑</h3>
              <fieldset className="settings-fields" disabled={busy}>
                {mappingFields.filter(([regime]) => market !== "BtcUs" || !settings.btc_us.rest_regimes.includes(regime)).map(([regime, label]) => (
                  <Fragment key={regime}>
                    <label>{label} 종목 코드
                      <input className="field" type="text" value={mapping[regime].code}
                        onChange={(event) => updateMapping(regime, "code", event.target.value)} />
                    </label>
                    <label>{label} 종목 이름
                      <input className="field" type="text" value={mapping[regime].name}
                        onChange={(event) => updateMapping(regime, "name", event.target.value)} />
                    </label>
                  </Fragment>
                ))}
              </fieldset>
              </>}
              <Button type="submit" variant="primary" disabled={busy}>거래 설정 저장</Button>
            </form>
          ) : loadError
            ? <p className="notice notice-error" role="alert">거래 설정을 불러오지 못했습니다. {loadError}</p>
            : <p role="status" className="empty-state">거래 설정을 불러오는 중…</p>}
          </div>}
          {tab === "keys" && <div className="settings-panel" role="tabpanel" id="settings-panel-keys" aria-labelledby="settings-tab-keys">
          <section aria-label="사용 중인 증권사" className="settings-section">
            <h3>사용 중인 증권사</h3>
            <p>국장 모의는 한국투자증권, 미장·비트코인 ETF는 토스증권, 비트코인은 업비트만 지원합니다. 국장 실전 증권사는 국장 실전 엔진이 꺼져 있을 때만 바꿀 수 있고, 바꾸기 전 증권사에 남은 보유분은 직접 정리해야 합니다. 토스로 돌려도 KOSPI200 분봉은 한국투자증권 실전 키로 받습니다.</p>
            {markets.flatMap((targetMarket) => modes.map((target) => {
              const engine = engines.find((item) => item.market === targetMarket && item.mode === target);
              const switchable = targetMarket === "Kr" && target === "Live";
              const broker = targetMarket === "Btc" ? "Upbit" : targetMarket !== "Kr" ? "Toss" : target === "Paper" ? "Kis" : settings?.kr_live_broker;
              return (
                <div className="engine-row" key={`${targetMarket}/${target}`}>
                  <div className="engine-name">
                    <b>{marketLabel[targetMarket]} {modeLabel[target]}</b>
                    {engine && (targetMarket === "Btc" && target === "Paper" ? <Badge tone="muted">키 불필요(시세만)</Badge> : <Badge tone={engine.has_keys ? "success" : "muted"}>{engine.has_keys ? "키 등록됨" : "키 미등록"}</Badge>)}
                  </div>
                  {switchable && settings ? (
                    <select className="field" aria-label="국장 실전 증권사" value={settings.kr_live_broker} disabled={busy || krLiveLocked(engine)}
                      onChange={(event) => setPendingBroker(event.target.value as Settings["kr_live_broker"])}>
                      {Object.entries(brokerLabel).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
                    </select>
                  ) : <span>{broker ? brokerLabel[broker] : "…"}</span>}
                </div>
              );
            }))}
            {settings && (
              <div className="engine-row">
                <div className="engine-name"><b>국장 실전 매수 주문</b></div>
                <select className="field" aria-label="국장 실전 매수 주문 방식" value={settings.kr_live_order}
                  disabled={busy || krLiveLocked(engines.find((item) => item.market === "Kr" && item.mode === "Live"))}
                  onChange={(event) => void requestOrderChange(event.target.value as Settings["kr_live_order"])}>
                  {Object.entries(orderLabel).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
                </select>
              </div>
            )}
          </section>
          <form onSubmit={saveCredentials} className="settings-section">
            <h3>한국투자증권 API 키</h3>
            <p>{isMock
              ? "예시 값을 입력해 저장 과정을 확인할 수 있습니다."
              : "키는 이 기기의 키체인에 저장되고 국장 엔진이 씁니다(토스를 고른 국장 실전도 KOSPI200 분봉 조회에 실전 키를 씁니다). 엔진을 다시 켜면 적용됩니다."}</p>
            <fieldset className="settings-fields" disabled={busy}>
              <label>저장할 엔진
                <select className="field" value={credMode} onChange={(event) => {
                  setCredMode(event.target.value as Mode);
                  setCredentials(blankCredentials);
                }}>
                  {modes.map((target) => <option key={target} value={target}>{modeLabel[target]}</option>)}
                </select>
              </label>
              <label>계좌번호
                <input className="field" autoComplete="off" placeholder="12345678-01" pattern="[0-9]{8}-[0-9]{2}"
                  required value={credentials.account} onChange={(event) => setCredentials({ ...credentials, account: event.target.value })} />
              </label>
              <label>앱 키
                <input className="field" type="password" autoComplete="off" required value={credentials.key}
                  onChange={(event) => setCredentials({ ...credentials, key: event.target.value })} />
              </label>
              <label>앱 시크릿
                <input className="field" type="password" autoComplete="off" required value={credentials.secret}
                  onChange={(event) => setCredentials({ ...credentials, secret: event.target.value })} />
              </label>
            </fieldset>
            <Button type="submit" variant="primary" disabled={busy}>API 키 저장</Button>
          </form>
          <form onSubmit={saveToss} className="settings-section">
            <h3>토스증권 API 키</h3>
            <p>{isMock
              ? "예시 값을 입력해 저장 과정을 확인할 수 있습니다."
              : "토스증권 WTS 설정 > Open API에서 발급하고, 이 기기의 IP를 허용 IP에 등록해야 합니다. 미장 엔진과 토스를 고른 국장 실전 엔진이 같이 쓰므로, 키는 토스를 쓰는 엔진을 모두 끈 뒤 저장합니다. 키는 키체인에 저장되고 엔진을 켤 때 적용됩니다."}</p>
            <fieldset className="settings-fields" disabled={busy}>
              <label>토스 계좌번호
                <input className="field" autoComplete="off" required value={toss.account}
                  onChange={(event) => setToss({ ...toss, account: event.target.value })} />
              </label>
              <label>클라이언트 ID
                <input className="field" type="password" autoComplete="off" required value={toss.id}
                  onChange={(event) => setToss({ ...toss, id: event.target.value })} />
              </label>
              <label>클라이언트 시크릿
                <input className="field" type="password" autoComplete="off" required value={toss.secret}
                  onChange={(event) => setToss({ ...toss, secret: event.target.value })} />
              </label>
            </fieldset>
            <Button type="submit" variant="primary" disabled={busy}>토스 키 저장</Button>
          </form>
          <form onSubmit={saveUpbit} className="settings-section">
            <h3>업비트 API 키</h3>
            <p>{isMock
              ? "예시 값을 입력해 저장 과정을 확인할 수 있습니다."
              : "업비트 Open API 관리에서 자산조회·주문조회·주문하기 권한으로 발급하고, 이 기기의 IP를 허용 IP에 등록해야 합니다. vitdaily 앱에 저장한 키가 있으면 처음 실행할 때 자동으로 옮겨 옵니다. 키는 키체인에 저장되고 비트코인 엔진을 다시 켜면 적용됩니다."}</p>
            <fieldset className="settings-fields" disabled={busy}>
              <label>Access Key
                <input className="field" type="password" autoComplete="off" required value={upbit.access}
                  onChange={(event) => setUpbit({ ...upbit, access: event.target.value })} />
              </label>
              <label>Secret Key
                <input className="field" type="password" autoComplete="off" required value={upbit.secret}
                  onChange={(event) => setUpbit({ ...upbit, secret: event.target.value })} />
              </label>
            </fieldset>
            <Button type="submit" variant="primary" disabled={busy}>업비트 키 저장</Button>
          </form>
          </div>}
          {tab === "slack" && <div className="settings-panel" role="tabpanel" id="settings-panel-slack" aria-labelledby="settings-tab-slack">
          <form onSubmit={saveWebhook} className="settings-section">
            <h3>Slack 알림 {slackSet !== null && <Badge tone={slackSet ? "success" : "muted"}>{slackSet ? "등록됨" : "미등록"}</Badge>}</h3>
            <p>실전 엔진의 체결·매도 완료와 앱 알림을 Slack으로 보냅니다. URL은 키체인에 저장되고, 비우고 저장하면 알림을 끕니다.</p>
            <fieldset className="settings-fields" disabled={busy}>
              <label>Incoming Webhook URL
                <input className="field" type="password" autoComplete="off" placeholder="https://hooks.slack.com/services/…"
                  value={webhook} onChange={(event) => setWebhook(event.target.value)} />
              </label>
            </fieldset>
            <div className="settings-actions">
              <Button disabled={busy || !slackSet} onClick={() => void sendSlackTest()}>테스트 전송</Button>
              <Button type="submit" variant="primary" disabled={busy}>Slack 알림 저장</Button>
            </div>
          </form>
          </div>}
        </div>
      </Modal>
      {confirm && (
        <Modal title={`${marketLabel[confirm.market]} ${modeLabel[confirm.mode]} 엔진 ${confirm.enabled ? "켜기" : "끄기"}`}
          onClose={() => setConfirm(null)} busy={busy}>
          <p className="confirm-detail">{confirm.detail}</p>
          <div className="modal-actions">
            <Button disabled={busy} onClick={() => setConfirm(null)}>취소</Button>
            <Button variant={confirm.enabled ? "primary" : "danger"} disabled={busy}
              onClick={() => void setEnabled(confirm.market, confirm.mode, confirm.enabled, true)}>
              {confirm.enabled ? "실전 엔진 켜기" : "엔진 끄기"}
            </Button>
          </div>
        </Modal>
      )}
      {pendingBroker && (
        <Modal title="국장 실전 증권사 바꾸기" onClose={() => setPendingBroker(null)} busy={busy}>
          <p className="confirm-detail">국장 실전 증권사를 {brokerLabel[pendingBroker]}(으)로 바꿉니다. 바꾸기 전 증권사에 남은 보유분은 직접 정리해야 합니다.</p>
          <div className="modal-actions">
            <Button disabled={busy} onClick={() => setPendingBroker(null)}>취소</Button>
            <Button variant="primary" disabled={busy} onClick={() => void saveKrLive({ kr_live_broker: pendingBroker }, `국장 실전 증권사를 ${brokerLabel[pendingBroker]}(으)로 바꿨습니다.`)}>증권사 바꾸기</Button>
          </div>
        </Modal>
      )}
      {pendingOrder && (
        <Modal title="국장 실전 매수 주문 방식 바꾸기" onClose={() => setPendingOrder(null)} busy={busy}>
          <OrderChangeDetail order={pendingOrder.order} settings={pendingOrder.saved} />
          <div className="modal-actions">
            <Button disabled={busy} onClick={() => setPendingOrder(null)}>취소</Button>
            <Button variant="primary" disabled={busy} onClick={() => void saveKrLive({ kr_live_order: pendingOrder.order }, `국장 실전 매수 주문을 ${orderLabel[pendingOrder.order]}(으)로 바꿨습니다. 다음에 엔진을 켤 때부터 적용됩니다.`)}>변경 완료</Button>
          </div>
        </Modal>
      )}
    </>
  );
}

/** 하루 투입금 외에 계좌에 더 넣어 둘 금액. 매도는 항상 시장가다. */
function OrderChangeDetail({ order, settings }: { order: Settings["kr_live_order"]; settings: Settings }) {
  const budget = settings.engines.live.daily_budget_krw;
  const won = marketFormat("Kr").money;
  const [normal, leverage] = order === "Market"
    ? [marketReservePct.normal, marketReservePct.leverage]
    : [settings.kr_limit_offset_pct, settings.kr_limit_offset_leverage_pct];
  const row = (label: string, pct: number) => {
    const extra = Math.ceil(budget * pct / 100);
    return <li>{label}: {pct}% 더, 약 {won(extra)} (계좌에 총 {won(budget + extra)})</li>;
  };
  return (
    <div className="confirm-detail">
      <p>국장 실전 매수를 {orderLabel[order]}(으)로 냅니다. 매도는 계속 시장가입니다. 하루 투입금 {won(budget)} 기준으로 계좌에 이만큼 더 있어야 합니다.</p>
      <ul>
        {row("일반 종목", normal)}
        {row(order === "Market" ? "레버리지 종목(최대)" : "레버리지 종목", leverage)}
      </ul>
      <p>{order === "Market"
        ? "시장가는 증권사가 상한가 기준으로 주문가능금액을 묶습니다. 레버리지는 거래소 안내상 가격제한폭이 60%라 최대치로 안내합니다."
        : "지정가는 현재가에 위 여유를 얹어 호가 단위로 올린 가격으로 내고, 체결은 그보다 싼 매도호가에 됩니다. 가격이 급히 오르면 체결되지 않고 취소될 수 있습니다. 레버리지는 이름에 '레버리지'·'2X'가 들어간 종목입니다."}</p>
    </div>
  );
}

/** 비트코인 엔진의 장 유형 기준폭과 거래량 진입 조건 */
function BtcFields({ mode, settings, market, onChange }: { mode: Mode; settings: Settings; market: Market; onChange: (next: Settings) => void }) {
  const key = btcSettingsKey(market);
  const btc = settings[key];
  const set = (patch: Partial<Settings["btc"]>) => onChange({ ...settings, [key]: { ...btc, ...patch } });
  const setVolume = (patch: Partial<Settings["btc"]["volume"]>) => set({ volume: { ...btc.volume, ...patch } });
  return <>
    <label>장 유형 기준폭 (%)
      <input className="field" type="number" min="0" step="any" required value={btc.regime_threshold_pct}
        onChange={(event) => set({ regime_threshold_pct: Number(event.target.value) })} />
      <small>판단 프롬프트의 상승·하락 기준과 같아야 합니다.</small>
    </label>
    <label>거래량 기준 배수
      <input className="field" type="number" min="0" step="any" required value={btc.volume.min_ratio}
        onChange={(event) => setVolume({ min_ratio: Number(event.target.value) })} />
      <small>직전 {btc.volume.window_min}분 거래량이 최근 {btc.volume.lookback_days}개 기록일 같은 구간 중앙값의 이 배수보다 적으면 새로 사지 않습니다.</small>
    </label>
    {market === "Btc" && <>
      <label>비트코인 모의 시작 원화 (원)
        <input className="field" type="number" min="0" step="1" required value={settings.btc_paper.cash_krw}
          onChange={(event) => onChange({ ...settings, btc_paper: { ...settings.btc_paper, cash_krw: Number(event.target.value) } })} />
        <small>모의 엔진 폴더에 가상 장부가 없을 때만 씁니다. 이미 거래한 가상 잔고는 바꾸지 않습니다.</small>
      </label>
      <label>비트코인 모의 수수료율
        <input className="field" type="number" min="0" step="any" required value={settings.btc_paper.fee_rate}
          onChange={(event) => onChange({ ...settings, btc_paper: { ...settings.btc_paper, fee_rate: Number(event.target.value) } })} />
        <small>가상 체결 금액에 매수·매도마다 곱합니다. 업비트 원화 마켓은 0.0005입니다.</small>
      </label>
    </>}
    {mode === "Live" && <label>{marketLabel[market]} 월 손실 기준 금액 ({currency[market]})
      <input className="field" type="number" min="0" step="any" required value={btc.monthly_base}
        onChange={(event) => set({ monthly_base: Number(event.target.value) })} />
      <small>이번 달 자동매매 손익이 이 금액의 월 누적 손실 한도(%)에 닿으면 정지합니다. 0이면 거래하지 않습니다.{market === "Btc" && " 실전 엔진만 씁니다. 모의는 가상 계좌 평가액으로 봅니다."}</small>
    </label>}
    <label>거래량 비교 기록일 수
      <input className="field" type="number" min="1" step="1" required value={btc.volume.lookback_days}
        onChange={(event) => setVolume({ lookback_days: Number(event.target.value) })} />
    </label>
    <label>거래량 비교 구간 (분)
      <input className="field" type="number" min="1" step="1" required value={btc.volume.window_min}
        onChange={(event) => setVolume({ window_min: Number(event.target.value) })} />
    </label>
  </>;
}

function ThemeSection() {
  const [theme, setTheme] = useState(loadTheme);
  return (
    <section aria-label="화면 테마" className="settings-section">
      <h3>화면 테마</h3>
      <p>바로 적용됩니다. 시스템을 고르면 macOS 다크 모드 설정을 따릅니다.</p>
      <div className="mode-tabs" role="group" aria-label="화면 테마">
        {themes.map(([value, label]) => (
          <button key={value} type="button" aria-pressed={theme === value} onClick={() => { setTheme(value); saveTheme(value); }}>{label}</button>
        ))}
      </div>
    </section>
  );
}

function AutostartSection() {
  const [on, setOn] = useState<boolean | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let active = true;
    api.getAutostart().then(
      (value) => { if (active) setOn(value); },
      (cause: unknown) => { if (active) setError(errorText(cause)); },
    );
    return () => { active = false; };
  }, []);
  async function toggle(next: boolean) {
    setError(null);
    try {
      await api.setAutostart(next);
      setOn(await api.getAutostart());
    } catch (cause) {
      setError(errorText(cause));
    }
  }
  return (
    <section aria-label="자동 실행" className="settings-section">
      <h3>자동 실행</h3>
      <p>켜면 macOS에 로그인할 때 앱이 자동으로 열립니다. 처음에는 꺼져 있습니다.</p>
      {error && <p className="notice notice-error" role="alert">{error}</p>}
      <label>
        <input type="checkbox" role="switch" checked={on ?? false} disabled={on === null} onChange={(event) => void toggle(event.target.checked)} /> 로그인할 때 자동 실행
      </label>
    </section>
  );
}
