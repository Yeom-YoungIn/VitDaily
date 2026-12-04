import { kstDate, kstTime, shiftDate } from "../clock";
import type { ChartView, DashboardView, EngineInfo, EventCounts, EventLevel, HoldingsView, Mode, PlanStep, Settings, SystemEvent, SystemLogView, TodayTradesView, TradeRow } from "../types";

let settings: Settings = {
  mode: "Paper",
  daily_budget_krw: 0,
  engines: {
    paper: { enabled: true, daily_budget_krw: 1_000_000 },
    live: { enabled: true, daily_budget_krw: 800_000 },
  },
  times: {
    judge_deadline: "08:45", plan: "08:50", entry_start: "09:05", invalidation_until: "10:00",
    force_close: "15:15", day_close: "15:30", midday_context: "12:00", midday_deadline: "12:45", midday_plan: "12:50",
  },
  vote: { window_days: 20, top_k: 3, min_share: 0.6, use_confidence: false },
  risk: {
    per_trade_stop_pct: 1.5, daily_loss_pct: 2, invalidation_move_pct: 0.7,
    sideways_invalidation_pct: 1, monthly_loss_pct: 8, max_entries_per_day: 3,
  },
};

const modes = ["Paper", "Live"] as const;
const getConfig = (mode: Mode) => settings.engines[mode === "Paper" ? "paper" : "live"];
const hasKeys = { Paper: true, Live: true };
const stopped = { Paper: true, Live: false };

const instruments = [
  { name: "삼성전자", code: "005930", price: 75_000 },
  { name: "SK하이닉스", code: "000660", price: 150_000 },
  { name: "NAVER", code: "035420", price: 200_000 },
  { name: "현대차", code: "005380", price: 150_000 },
];

function trades(mode: Mode, date = kstDate()): TradeRow[] {
  const row = (time: string, index: number, side: TradeRow["side"], qty: number, pnl: number | null = null): TradeRow => {
    const { code, name, price } = instruments[index];
    return { at: `${date}T${time}:00`, code, name, side, qty, price, amount: price * qty, realized_pnl: pnl, status: "체결" };
  };
  if (mode === "Live") return [
    row("12:16", 2, "Sell", 3, -8_300),
    row("10:18", 2, "Buy", 3),
    row("09:05", 1, "Buy", 1),
  ];
  return [
    row("13:12", 0, "Sell", 4, 12_000),
    row("12:45", 1, "Buy", 2),
    row("12:21", 2, "Sell", 3, 28_000),
    row("11:05", 3, "Buy", 2),
    row("10:52", 0, "Sell", 6, -4_000),
    row("10:28", 2, "Buy", 3),
    row("10:14", 3, "Buy", 3),
    row("09:41", 1, "Sell", 2, 12_000),
    row("09:22", 0, "Buy", 6),
    row("09:03", 0, "Buy", 4),
  ];
}

function holdings(mode: Mode): HoldingsView {
  const quantities = mode === "Paper" ? [16, 8, 4, 6] : [10, 5, 0, 0];
  const positions = instruments.flatMap(({ code, name, price }, i) => {
    const qty = quantities[i];
    return qty ? [{ code, name, qty, avg_price: price - 2_300 + i * 1_700, current_price: price, eval_krw: qty * price }] : [];
  });
  const cash_krw = mode === "Paper" ? 6_248_000 : 1_750_000;
  return { positions, cash_krw, total_eval_krw: cash_krw + positions.reduce((sum, p) => sum + p.eval_krw, 0) };
}

function events(mode: Mode): SystemEvent[] {
  const prefix = mode === "Paper" ? "[모의]" : "[실전]";
  const event = (time: string, level: EventLevel, service: string, message: string, detail: string | null = null): SystemEvent =>
    ({ at: `${kstDate()}T${time}+09:00`, level, service, message: `${prefix} ${message}`, detail });
  return [
    event("13:12:24", "INFO", "Order Worker", "매도 체결", mode === "Paper" ? "삼성전자 4주 체결" : "NAVER 3주 체결"),
    event("12:50:02", "INFO", "Strategy Engine", "정오 재판단 완료", "오전 계획을 유지합니다."),
    event("12:00:07", "INFO", "Scheduler", "정오 상황 파일 저장"),
    event("11:45:37", "WARN", "Market Data", "분봉 수신 지연으로 재조회"),
    event("11:45:32", "ERROR", "Broker API", "시세 응답 시간 초과", "다음 조회에서 다시 연결했습니다."),
    event("09:05:15", "INFO", "Trading Engine", "장중 매매 시작"),
    event("08:53:02", "WARN", "Strategy Engine", "일부 모델 판단이 늦게 도착"),
    event("08:50:04", "INFO", "Scheduler", "오늘 계획 확정", "모델 4개 중 3개가 같은 장 유형으로 판단했습니다."),
    event("08:30:12", "INFO", "Health Check", "엔진 연결 확인"),
    event("08:30:01", "INFO", "Trading Engine", "거래 엔진 시작"),
  ];
}

function counts(events: SystemEvent[]): EventCounts {
  return {
    info: events.filter(({ level }) => level === "INFO").length,
    warn: events.filter(({ level }) => level === "WARN").length,
    error: events.filter(({ level }) => level === "ERROR").length,
  };
}

function steps(mode: Mode): PlanStep[] {
  const panel: NonNullable<PlanStep["judgments"]> = {
    decision_label: "횡보", share: 0.75,
    models: [
      { model_id: "Sonnet", regime: "sideways", confidence: 0.74, reasons: ["상승 갭의 차익 실현 가능성이 높아요.", "전일 움직임을 반영해 횡보 구간을 예상해요."] },
      { model_id: "Sol", regime: "down", confidence: 0.58, reasons: ["장중 매도 압력이 커질 수 있어요."] },
    ],
  };
  return [
    { key: "judgment", title: "AI 시장 판단", time: "08:20", state: "Done", judgments: panel },
    { key: "plan", title: "오늘 계획 확정", time: "08:50", state: "Done", judgments: null },
    { key: "trade", title: "장중 매매", time: "09:00", state: stopped[mode] ? "Stopped" : "Running", judgments: null },
    { key: "midday", title: "정오 재판단", time: "12:50", state: "Done", judgments: panel },
    { key: "close", title: "전량 정리", time: "15:15", state: "Pending", judgments: null },
    { key: "journal", title: "일지·채점", time: "15:30", state: "Pending", judgments: null },
  ];
}

function chart(): ChartView {
  const [hh, mm] = kstTime().split(":").map(Number);
  const until = Math.min(Math.max(hh * 60 + mm, 9 * 60 + 30), 15 * 60 + 30);
  const price = (i: number) => Math.round((84_135 + Math.sin(i / 18) * 180 - i * 0.4) / 5) * 5;
  const at = (i: number) => `${String(9 + Math.floor(i / 60)).padStart(2, "0")}:${String(i % 60).padStart(2, "0")}:00`;
  const bars = Array.from({ length: until - 9 * 60 + 1 }, (_, i) => {
    const open = i ? price(i - 1) : 84_135;
    const close = price(i);
    return { time: at(i), open, high: Math.max(open, close) + 10, low: Math.min(open, close) - 10, close, volume: 800 + (i * 37) % 900 };
  });
  const fill = (side: "Buy" | "Sell", i: number) => ({ side, code: "069500", qty: 12, price: price(i), time: at(i) });
  return {
    code: "069500", name: "KODEX 200", updated_at: bars[bars.length - 1].time, bars,
    lines: [{ label: "매수 기준", price: 83_882.6 }, { label: "매도 기준", price: 84_135 }, { label: "손절선", price: 83_700 }],
    fills: [fill("Buy", 25), fill("Sell", 55)].filter((f) => f.time <= bars[bars.length - 1].time),
  };
}

export const mockApi = {
  async getDashboard(mode: Mode): Promise<DashboardView> {
    const date = kstDate();
    const fills = trades(mode, date);
    const today_trades: TodayTradesView = {
      buy_count: 0, sell_count: 0, buy_amount: 0, sell_amount: 0,
      hourly: Array.from({ length: 7 }, (_, i) => ({ hour: 9 + i, buy: 0, sell: 0 })),
    };
    for (const row of fills) {
      const slot = today_trades.hourly[Number(row.at.slice(11, 13)) - 9];
      if (row.side === "Buy") {
        today_trades.buy_count++;
        today_trades.buy_amount += row.amount;
        slot.buy += row.amount;
      } else {
        today_trades.sell_count++;
        today_trades.sell_amount += row.amount;
        slot.sell += row.amount;
      }
    }
    const daily_pnl = [25_000, -12_000, 48_000, 32_000, -18_000, 62_000, 40_000, -24_000, 88_000, 40_000, 0, 48_000]
      .map((pnl, i, all) => ({ date: shiftDate(date, (i - all.length + 1) * 2), pnl: mode === "Paper" ? pnl : Math.round(pnl * -0.28), no_trade: pnl === 0 ? "판단 갈림" : null }));
    const enabled = getConfig(mode).enabled;
    const { cash_krw, total_eval_krw } = holdings(mode);
    const today_realized = fills.reduce((sum, row) => sum + (row.realized_pnl ?? 0), 0);
    const month_pnl = daily_pnl.reduce((sum, day) => sum + day.pnl, 0);
    const month_return_pct = month_pnl / (total_eval_krw - month_pnl) * 100;
    return {
      mode, running_mode: enabled ? mode : null, halted: false, last_error: null, days: [], chart: enabled ? chart() : null,
      total_value_krw: enabled ? total_eval_krw : null, month_return_pct,
      today: {
        date, status: stopped[mode] ? "종료(사용자 중지)" : "대기", can_resume: enabled && stopped[mode] && mode === "Paper",
        resume_block: null, unrealized_pct: null, afternoon: "오전 계획 유지",
        decision: { Trade: { regime: "sideways", share: 0.75, voters: ["Sonnet", "Opus", "Astra"] } },
        instrument: { code: "069500", name: "KODEX 200", strategy: { RangeRevert: { band_pct: 0.3 } } },
        reasons: ["차익 실현에 따라 시가 근처에서 등락할 수 있어요."],
      },
      metrics: {
        total_eval: enabled ? total_eval_krw : null, total_eval_delta: enabled ? month_pnl : null, month_return_pct, month_pnl,
        today_realized, today_realized_pct: today_realized / getConfig(mode).daily_budget_krw * 100,
        cash: enabled ? cash_krw : null, cash_ratio: enabled ? cash_krw / total_eval_krw * 100 : null,
      },
      daily_pnl, plan_steps: steps(mode), today_trades, recent_trades: fills.slice(0, 4),
      connection: { system_ok: true, broker_ok: enabled ? true : null, detail: null },
    };
  },
  async getTrades(mode: Mode, from: string, to: string) {
    return [kstDate(), shiftDate(kstDate(), -1), shiftDate(kstDate(), -2)]
      .filter((date) => from <= date && date <= to).flatMap((date) => trades(mode, date));
  },
  async getHoldings(mode: Mode) {
    if (!getConfig(mode).enabled) throw new Error("엔진 꺼짐");
    return holdings(mode);
  },
  async getSystemLog(mode: Mode, from: string, to: string, level?: EventLevel, service?: string, search?: string): Promise<SystemLogView> {
    const today = events(mode);
    const inRange = today.filter(({ at }) => from <= at.slice(0, 10) && at.slice(0, 10) <= to);
    const term = search?.trim().toLowerCase();
    const enabled = getConfig(mode).enabled;
    return {
      events: inRange.filter((v) => (!level || v.level === level) && (!service || v.service === service)
        && (!term || `${v.message} ${v.detail ?? ""} ${v.service}`.toLowerCase().includes(term))),
      counts: counts(inRange), today_counts: counts(today), api_latency_ms: enabled ? 124 : null,
      engine_status: enabled ? "Running" : "Off",
      services: [
        { name: "Order Worker", ok: enabled, detail: enabled ? "정상" : "엔진 꺼짐" },
        { name: "Market Data", ok: enabled, detail: enabled ? "정상" : "엔진 꺼짐" },
        { name: "Scheduler", ok: enabled, detail: enabled ? "정상" : "엔진 꺼짐" },
        { name: "Storage", ok: true, detail: "정상" },
        { name: "Broker API", ok: enabled, detail: null },
      ],
    };
  },
  async getEngines(): Promise<EngineInfo[]> {
    return modes.map((mode) => {
      const { enabled } = getConfig(mode);
      return { mode, enabled, status: enabled ? "Running" : "Off", has_keys: hasKeys[mode] };
    });
  },
  async setEngineEnabled(mode: Mode, enabled: boolean, confirmed: boolean) {
    if (mode === "Live" && enabled && !confirmed) throw new Error("확인 필요");
    getConfig(mode).enabled = enabled;
    return null;
  },
  async getSettings() { return structuredClone(settings); },
  async saveSettings(next: Settings) {
    const { paper, live } = settings.engines;
    settings = structuredClone(next);
    settings.engines.paper.enabled = paper.enabled;
    settings.engines.live.enabled = live.enabled;
  },
  async saveKisCredentials(mode: Mode, key: string, secret: string, account: string) {
    if (!key.trim() || !secret.trim() || !/^\d{8}-\d{2}$/.test(account)) throw new Error("키와 계좌번호(12345678-01)를 확인해 주세요");
    hasKeys[mode] = true;
  },
  async stopToday(mode: Mode) {
    if (!getConfig(mode).enabled) throw new Error("엔진 꺼짐");
    stopped[mode] = true;
  },
  async resumeTrading(_mode: Mode) {},
  async resumeTradingNow(mode: Mode) {
    if (mode !== "Paper") throw new Error("실전 모드에서는 사용할 수 없습니다");
    if (!getConfig(mode).enabled || !stopped[mode]) throw new Error("거래를 재개할 수 없습니다");
    stopped[mode] = false;
    return "오늘 거래를 재개했습니다";
  },
};
