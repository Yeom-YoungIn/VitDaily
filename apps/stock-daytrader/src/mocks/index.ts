import { kstDate, kstTime, marketDate, marketTime, shiftDate, shiftHm } from "../clock";
import type { AccuracyReport, ComparisonReport, ChartView, DashboardView, EngineInfo, EventCounts, EventLevel, HoldingsView, Market, Mode, PlanStep, Regime, RetroSegment, RetroView, Settings, SystemEvent, SystemLogView, TodayTradesView, TradeRow } from "../types";

let autostart = false;
let slackSet = false;
const krMapping = {
  up: { code: "122630", name: "KODEX 레버리지", strategy: { kind: "OpenEntry" } },
  down: { code: "252670", name: "KODEX 200선물인버스2X", strategy: { kind: "OpenEntry" } },
  sideways: { code: "069500", name: "KODEX 200", strategy: { kind: "RangeRevert", band_pct: 0.3 } },
} as const;
const usMapping = {
  up: { code: "TQQQ", name: "ProShares UltraPro QQQ", strategy: { kind: "OpenEntry" } },
  down: { code: "SQQQ", name: "ProShares UltraPro Short QQQ", strategy: { kind: "OpenEntry" } },
  sideways: { code: "QQQ", name: "Invesco QQQ Trust", strategy: { kind: "RangeRevert", band_pct: 0.3 } },
} as const;
const defaultRisk = {
  per_trade_stop_pct: 1.5, daily_loss_pct: 2, invalidation_move_pct: 0.7,
  sideways_invalidation_pct: 1, monthly_loss_pct: 8, max_entries_per_day: 3,
  trailing_start_pct: 2, trailing_pct: 1, buy_retry_cooldown_min: 5,
  invalidation_confirm_bars: 1, invalidation_rebase: false, shadow_hold_minutes: 45, shadow_min_gap: 0.05,
};
const btcRisk = { ...defaultRisk, invalidation_move_pct: 1, invalidation_confirm_bars: 3, invalidation_rebase: true };
const btcInstrument = { code: "KRW-BTC", name: "비트코인", strategy: { kind: "OpenEntry" } } as const;
const btcUsMapping = {
  up: { code: "BITX", name: "2x Bitcoin Strategy ETF", strategy: { kind: "OpenEntry" } },
  down: { code: "SBIT", name: "ProShares UltraShort Bitcoin ETF", strategy: { kind: "OpenEntry" } },
  sideways: { code: "BITX", name: "2x Bitcoin Strategy ETF", strategy: { kind: "OpenEntry" } },
} as const;
const btcEngine = (enabled: boolean, budget: number, mapping: Settings["engines"]["live"]["mapping"]) =>
  ({ enabled, rest_on_weak_evidence: false, daily_budget_krw: budget, monthly_target_pct: 0, mapping: structuredClone(mapping), risk: { ...btcRisk } });
const btcVolume = { lookback_days: 20, window_min: 60, min_ratio: 0.7 };
let settings: Settings = {
  mode: "Paper",
  daily_budget_krw: 0,
  engines: {
    paper: { enabled: true, rest_on_sideways: false, rest_on_weak_evidence: false, daily_budget_krw: 1_000_000, monthly_target_pct: 0, mapping: structuredClone(krMapping), risk: { ...defaultRisk } },
    live: { enabled: true, rest_on_weak_evidence: false, daily_budget_krw: 800_000, monthly_target_pct: 1.5, mapping: structuredClone(krMapping), risk: { ...defaultRisk } },
  },
  times: {
    judge_deadline: "08:45", plan: "08:50", entry_start: "09:05", invalidation_until: "10:00",
    force_close: "15:15", day_close: "15:30", midday_context: "12:00", midday_deadline: "12:45", midday_plan: "12:50",
  },
  vote: { window_days: 20, top_k: 3, min_share: 0.6, use_confidence: false },
  kr_live_broker: "Kis",
  us_paper: { cash_usd: 1000, fee_rate: 0.001 },
  btc_us_paper: { cash_usd: 1000, fee_rate: 0.001 },
  btc_paper: { cash_krw: 1_000_000, fee_rate: 0.0005 },
  kr_live_order: "Market",
  kr_afternoon_hold_minutes: 45,
  kr_limit_offset_pct: 0.3,
  kr_limit_offset_leverage_pct: 0.5,
  us: {
    engines: {
      paper: { enabled: false, rest_on_weak_evidence: true, daily_budget_krw: 0, monthly_target_pct: 0, mapping: structuredClone(usMapping), risk: { ...defaultRisk } },
      live: { enabled: true, rest_on_weak_evidence: true, daily_budget_krw: 500, monthly_target_pct: 0, mapping: structuredClone(usMapping), risk: { ...defaultRisk } },
    },
    times: {
      judge_deadline: "09:05", plan: "09:10", entry_start: "09:35", invalidation_until: "10:30",
      force_close: "15:45", fractional_close: "14:50", day_close: "16:00", midday_context: "10:40", midday_deadline: "11:25", midday_plan: "11:30",
    },
    paper_index_code: "QQQ", index_code: "QQQ", fractional_buffer_pct: 0.5, fractional_min_usd: 1, limit_offset_pct: 0.3, monthly_base_usd: 1_000, toss_rate_limit_retries: 3, toss_rate_limit_backoff_ms: 1000,
  },
  btc: {
    engines: { paper: btcEngine(false, 0, { up: btcInstrument, down: btcInstrument, sideways: btcInstrument }), live: btcEngine(true, 1_000_000, { up: btcInstrument, down: btcInstrument, sideways: btcInstrument }) },
    times: {
      judge_deadline: "08:45", plan: "08:50", entry_start: "09:05", invalidation_until: "15:15",
      force_close: "15:15", day_close: "15:30", midday_context: "12:00", midday_deadline: "12:45", midday_plan: "12:50",
    },
    regime_threshold_pct: 1, rest_regimes: ["down", "sideways"], volume: { ...btcVolume }, monthly_base: 3_000_000,
  },
  btc_us: {
    engines: { paper: btcEngine(false, 0, btcUsMapping), live: btcEngine(false, 0, btcUsMapping) },
    times: {
      judge_deadline: "09:05", plan: "09:10", entry_start: "09:35", invalidation_until: "15:45",
      force_close: "15:45", day_close: "16:00", midday_context: "10:40", midday_deadline: "11:25", midday_plan: "11:30",
    },
    regime_threshold_pct: 1, rest_regimes: ["sideways"], volume: { ...btcVolume }, monthly_base: 0,
  },
};
/** 예시 환율(브라우저 예시 화면 전용) */
const mockFx = 1385.2;
/** 예시 화면은 미국 표준시(서머타임 아님) 기준으로 한국 시간을 보인다 */
const mockShift = 840;

const modes = ["Paper", "Live"] as const;
const markets = ["Kr", "Us", "Btc", "BtcUs"] as const;
const marketEngines = (market: Market) => ({ Kr: settings.engines, Us: settings.us.engines, Btc: settings.btc.engines, BtcUs: settings.btc_us.engines })[market];
const getConfig = (mode: Mode, market: Market = "Kr") => marketEngines(market)[mode === "Paper" ? "paper" : "live"];
let hasUpbitKeys = true;
const hasKeys = { Paper: true, Live: true };
let hasTossKeys = true;
const stopped: Record<string, boolean> = { "Kr/Paper": true, "Kr/Live": false, "Us/Paper": false, "Us/Live": false, "Btc/Live": false, "BtcUs/Live": false };

const usInstruments = [
  { name: "ProShares UltraPro QQQ", code: "TQQQ", price: 82.41 },
  { name: "ProShares UltraPro Short QQQ", code: "SQQQ", price: 9.87 },
  { name: "Invesco QQQ Trust", code: "QQQ", price: 521.3 },
];

function usTrades(mode: Mode, date = marketDate("Us")): TradeRow[] {
  const row = (time: string, index: number, side: TradeRow["side"], qty: number, pnl: number | null = null): TradeRow => {
    const { code, name, price } = usInstruments[index];
    return { at: `${date}T${time}:00`, code, name, side, qty, price, amount: Math.round(price * qty * 100) / 100, realized_pnl: pnl, status: "체결" };
  };
  if (mode === "Live") return [];
  return [row("11:31", 0, "Sell", 12, 18.36), row("09:35", 0, "Buy", 12)];
}

function usHoldings(mode: Mode): HoldingsView {
  const positions = mode === "Paper" ? [{ code: "QQQ", name: "Invesco QQQ Trust", qty: 1, avg_price: 518.2, current_price: 521.3, eval_krw: 521.3 }] : [];
  const cash_krw = mode === "Paper" ? 4_478.7 : 1_200;
  return { positions, cash_krw, total_eval_krw: cash_krw + positions.reduce((sum, p) => sum + p.eval_krw, 0), fx_krw: mockFx };
}

function usSteps(): PlanStep[] {
  const panel: NonNullable<PlanStep["judgments"]> = {
    decision_label: "상승", share: 0.67,
    models: [
      { model_id: "Sonnet", regime: "up", confidence: 0.62, reasons: ["간밤 반도체 강세가 이어질 가능성이 커요.", "QQQ 프리마켓이 +0.6%예요."] },
      { model_id: "Sol", regime: "sideways", confidence: 0.48, reasons: ["CPI 발표 전 관망세가 예상돼요."] },
    ],
  };
  const step = (key: string, title: string, time: string, state: PlanStep["state"], judgments: PlanStep["judgments"] = null): PlanStep =>
    ({ key, title, time, state, judgments, kst_time: shiftHm(time, mockShift) });
  return [
    step("judgment", "AI 시장 판단", "08:50", "Done", panel),
    step("plan", "오늘 계획 확정", "09:10", "Done"),
    step("trade", "장중 매매", "09:30", "Running"),
    step("midday", "정오 재판단", "11:30", "Done", panel),
    step("close", "전량 정리", "15:45", "Pending"),
    step("journal", "일지·채점", "16:00", "Pending"),
  ];
}

function usChart(): ChartView {
  const [hh, mm] = marketTime("Us").split(":").map(Number);
  const until = Math.min(Math.max(hh * 60 + mm, 10 * 60 + 30), 16 * 60);
  const bars = Array.from({ length: until - (9 * 60 + 30) + 1 }, (_, i) => {
    const close = Math.round((82.1 + Math.sin(i / 20) * 0.6 + i * 0.002) * 100) / 100;
    const m = 9 * 60 + 30 + i;
    const time = `${String(Math.floor(m / 60)).padStart(2, "0")}:${String(m % 60).padStart(2, "0")}:00`;
    return { time, open: close, high: close + 0.05, low: close - 0.05, close, volume: 10_000 };
  });
  return {
    code: "TQQQ", name: "ProShares UltraPro QQQ", updated_at: bars[bars.length - 1].time, bars,
    lines: [{ label: "손절선", price: 80.94 }],
    fills: [{ side: "Buy", code: "TQQQ", qty: 12, price: 82.17, time: "09:35:00" }],
  };
}

async function usDashboard(mode: Mode): Promise<DashboardView> {
  const date = marketDate("Us");
  const fills = usTrades(mode, date);
  const hourly = Array.from({ length: 8 }, (_, i) => ({ hour: 9 + i, buy: 0, sell: 0 }));
  for (const row of fills) hourly[Number(row.at.slice(11, 13)) - 9][row.side === "Buy" ? "buy" : "sell"] += row.amount;
  const buys = fills.filter((row) => row.side === "Buy");
  const sells = fills.filter((row) => row.side === "Sell");
  const daily_pnl = [12.4, -6.1, 0, 21.8, 9.3, -14.2, 18.36]
    .map((pnl, i, all) => ({ date: shiftDate(date, (i - all.length + 1) * 2), pnl, no_trade: pnl === 0 ? "투입금이 1주 가격보다 작음" : null }));
  const enabled = getConfig(mode, "Us").enabled;
  const { cash_krw, total_eval_krw } = usHoldings(mode);
  const today_realized = sells.reduce((sum, row) => sum + (row.realized_pnl ?? 0), 0);
  const month_pnl = daily_pnl.reduce((sum, day) => sum + day.pnl, 0);
  return {
    mode, running_mode: enabled ? mode : null, halted: false, last_error: null, days: [], chart: enabled ? usChart() : null,
    positions: enabled ? usHoldings(mode).positions : null,
    total_value_krw: enabled ? total_eval_krw : null, month_return_pct: month_pnl / total_eval_krw * 100,
    fx_krw: enabled ? mockFx : undefined, kst_offset_minutes: mockShift,
    today: {
      date, status: "보유 중", can_resume: false, resume_block: null, unrealized_pct: 0.29, afternoon: "오전 계획 유지(오전과 같은 장 유형)", budget_note: "투입금 $80.00 (설정 $75.00, 누적 손익 +$5.00)",
      decision: { Trade: { regime: "up", share: 0.67, voters: ["Sonnet", "Opus"] } },
      instrument: { code: "TQQQ", name: "ProShares UltraPro QQQ", strategy: { kind: "OpenEntry" } },
      reasons: ["간밤 반도체 강세가 이어질 가능성이 커요."],
    },
    metrics: {
      total_eval: enabled ? total_eval_krw : null, total_eval_delta: enabled ? month_pnl : null, month_return_pct: month_pnl / total_eval_krw * 100, month_pnl, month_target_pct: getConfig(mode, "Us").monthly_target_pct || null,
      today_realized, today_realized_pct: today_realized / getConfig(mode, "Us").daily_budget_krw * 100,
      cash: enabled ? cash_krw : null, cash_ratio: enabled ? cash_krw / total_eval_krw * 100 : null,
    },
    daily_pnl, plan_steps: usSteps(),
    today_trades: { buy_count: buys.length, sell_count: sells.length, buy_amount: buys.reduce((a, r) => a + r.amount, 0), sell_amount: sells.reduce((a, r) => a + r.amount, 0), hourly },
    recent_trades: fills.slice(0, 4),
    connection: { system_ok: true, broker_ok: enabled ? true : null, detail: null },
  };
}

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

function usEvents(mode: Mode): SystemEvent[] {
  const prefix = mode === "Paper" ? "[미장 모의]" : "[미장 실전]";
  const event = (time: string, level: EventLevel, service: string, message: string, detail: string | null = null): SystemEvent =>
    ({ at: `${marketDate("Us")}T${time}-05:00`, level, service, message: `${prefix} ${message}`, detail });
  return [
    event("11:30:03", "INFO", "Strategy Engine", "정오 재판단", "오전 계획 유지(오전과 같은 장 유형)"),
    event("09:35:12", "INFO", "Order Worker", "주문 체결", "TQQQ 12주 @ $82.17"),
    event("09:35:02", "INFO", "Order Worker", "주문 접수", "지정가 $82.42 (현재가 +0.3%)"),
    event("09:10:04", "INFO", "Strategy Engine", "오늘 계획: Up (득표 67%) → TQQQ OpenEntry, 투입금 1000"),
    event("08:50:01", "INFO", "Trading Engine", "거래 엔진 시작"),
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
    { key: "trade", title: "장중 매매", time: "09:00", state: stopped[`Kr/${mode}`] ? "Stopped" : "Running", judgments: null },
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

function retroView(date: string): RetroView {
  const at = (i: number) => `${String(9 + Math.floor(i / 60)).padStart(2, "0")}:${String(i % 60).padStart(2, "0")}:00`;
  // 정오(12:50, 230번째 분)에 114800에서 069500으로 갈아탄 날: 구간마다 그 종목 분봉만 쓴다.
  const segment = (label: string, code: string, name: string, regime: Regime, base: number, from: number, to: number, buyAt: number, sellAt: number, exit: string, holdUntil: string): RetroSegment => {
    const price = (i: number) => Math.round((base + Math.sin(i / 18) * base / 470 - i * base / 200_000) / 5) * 5;
    const bars = Array.from({ length: to - from }, (_, k) => {
      const i = from + k;
      const open = k ? price(i - 1) : base;
      const close = price(i);
      return { time: at(i), open, high: Math.max(open, close) + 10, low: Math.min(open, close) - 10, close, volume: 800 + (i * 37) % 900 };
    });
    // 최적 매매: 최저 저가에 사서 그 뒤 최고 고가에 파는 구간
    let low = 0, buyIdx = 0, sellIdx = 1, gain = -Infinity;
    bars.forEach((bar, i) => {
      if (bar.low < bars[low].low) low = i;
      if (i > low && bar.high / bars[low].low > gain) { gain = bar.high / bars[low].low; buyIdx = low; sellIdx = i; }
    });
    const best = { buy_time: bars[buyIdx].time, buy_price: bars[buyIdx].low, sell_time: bars[sellIdx].time, sell_price: bars[sellIdx].high, return_pct: (gain - 1) * 100 };
    const fill = (side: "Buy" | "Sell", i: number) => ({ side, code, qty: 12, price: price(i), time: at(i) });
    const [buy, sell] = [fill("Buy", buyAt), fill("Sell", sellAt)];
    const actualPct = (sell.price / buy.price - 1) * 100;
    const pnl = (sell.price - buy.price) * Number(buy.qty);
    return {
      label, code, name, regime, bars, fills: [buy, sell], best,
      actual: { entry_time: buy.time, entry_price: buy.price, exit_time: sell.time, exit_price: sell.price, return_pct: actualPct, exit_reason: exit, pnl_krw: 4_140 },
      missed_pct: best.return_pct - actualPct,
      rules: [
        { label: "현재 규칙", pnl_krw: pnl, exit_reason: exit },
        { label: `${holdUntil}까지 보유`, pnl_krw: (bars[bars.length - 1].close - buy.price) * Number(buy.qty), exit_reason: null },
      ],
    };
  };
  const afternoon = segment("오후", "069500", "KODEX 200", "sideways", 84_135, 230, 6 * 60 + 31, 235, 290, "손절", "15:15");
  return {
    retro: {
      date,
      segments: [segment("오전", "114800", "KODEX 인버스", "down", 4_210, 0, 230, 6, 230, "재계획", "12:50"), afternoon],
      rest: null,
      instruments: [
        { regime: "up", code: "122630", name: "KODEX 레버리지", strategy_pnl_krw: -8_400, strategy_exit: "손절", hold_pnl_krw: -12_300 },
        { regime: "down", code: "114800", name: "KODEX 인버스", strategy_pnl_krw: 11_940, strategy_exit: "트레일링 스탑", hold_pnl_krw: 15_200 },
        { regime: "sideways", code: "069500", name: "KODEX 200", strategy_pnl_krw: afternoon.rules[0].pnl_krw, strategy_exit: "손절", hold_pnl_krw: -6_100 },
      ],
      midday: { morning_kept_pnl_krw: 11_940, actual_pnl_krw: 4_140 },
      scoring: {
        morning: [
          { model: "Claude-Opus-5.5-High", regime: "up", confidence: 0.4, hit: false, replan_hit: null },
          { model: "Claude-Sonnet-5.5-High", regime: "down", confidence: 0.38, hit: true, replan_hit: null },
          { model: "Codex-Astra-6.2-High", regime: "down", confidence: 0.43, hit: true, replan_hit: null },
          { model: "Codex-Sol-6.2-High", regime: "sideways", confidence: 0.39, hit: false, replan_hit: null },
          { model: "Codex-Sol-6.2-MAX", regime: "down", confidence: 0.46, hit: true, replan_hit: null },
        ],
        morning_decision: "down", actual: "down",
        midday: [
          { model: "claude-opus-5-5-high", regime: "down", confidence: 0.37, hit: true, replan_hit: false },
          { model: "codex-astra-6.2-high", regime: "sideways", confidence: 0.37, hit: false, replan_hit: true },
          { model: "codex-sol-6.2-high", regime: "sideways", confidence: 0.39, hit: false, replan_hit: true },
        ],
        midday_decision: "sideways", midday_actual: "down", replan_actual: "sideways", midday_outcome: "재계획 횡보",
      },
      issues: [{ level: "ERROR", service: "Order Worker", message: "주문 실패 Buy { code: \"069500\", qty: 1 }: KIS APBK0952 주문가능금액을 초과 했습니다", count: 68, first: "12:52:04", last: "13:59:04" }],
    },
    modes: [
      { mode: "Paper", morning: "하락 → 114800", midday: "재계획 횡보", buys: 3, sells: 2, realized_pnl_krw: 4_140, order_failures: 0, top_failure: null, exit: null },
      { mode: "Live", morning: "하락 → 114800", midday: "재계획 횡보", buys: 0, sells: 0, realized_pnl_krw: 0, order_failures: 39, top_failure: "APBK0952 38", exit: "사용자 중지" },
    ],
    notes: [
      { model: "claude", written_at: `${date}T16:10:00+09:00`, summary: "오전 하락 판단은 맞았지만 정오에 횡보로 바꿔 손실이 났어요.",
        judgment_review: "오전 하락(5표 중 3표)은 맞았고, 정오 횡보(3표 중 2표)는 틀렸어요. 정오에 하락을 고른 모델만 맞았어요.",
        causes: [{ stage: "판단", text: "정오 재계획이 맞던 오전 판단을 뒤집었어요." }, { stage: "주문", text: "실전은 주문가능금액 부족으로 매수가 68번 거절됐어요." }],
        buy_reason: null, sell_reason: null,
        suggestions: ["[제안] 실전 투입금을 주문가능금액 ÷ 1.4 이하로 낮춘다 (주문 실패)", "[관찰] 정오 재계획이 오전 판단을 뒤집고 틀림 (최근 10거래일 중 1번째)"] },
      { model: "codex", written_at: `${date}T16:12:00+09:00`, summary: "최적 구간은 10시 30분 이후 반등이었어요.",
        judgment_review: "", causes: [],
        buy_reason: "초반 변동성이 커서 신호가 불안정했어요.", sell_reason: "손절 이후 반등을 놓쳤어요.", suggestions: [] },
      { model: "codex-sol-6.2-high", written_at: `${date}T16:14:00+09:00`, summary: "하락 종목이 정답이었는데 정오에 갈아탔어요.",
        judgment_review: "오전 하락은 맞고 정오 횡보는 틀렸어요.",
        causes: [{ stage: "판단", text: "정오 횡보 판단이 틀렸어요." }, { stage: "종목", text: "하락 종목 114800이 세 종목 중 가장 나았어요(시가 보유 +15,200원)." }],
        buy_reason: null, sell_reason: null,
        suggestions: ["[제안] 실전 투입금을 주문가능금액 ÷ 1.4 이하로 낮춘다 (주문 실패)"] },
    ],
  };
}

export const mockApi = {
  async getRetro(_market: Market, _mode: Mode, date: string): Promise<RetroView | null> {
    return retroView(date);
  },
  async getDashboard(market: Market, mode: Mode): Promise<DashboardView> {
    if (market === "Us") return usDashboard(mode);
    if (market === "BtcUs") {
      const view = await usDashboard(mode);
      const enabled = getConfig(mode, market).enabled;
      return { ...view, running_mode: enabled ? mode : null, chart: null, recent_trades: [],
        positions: enabled ? [{ code: "BITX", name: "2x Bitcoin Strategy ETF", qty: 10, avg_price: 38.2, current_price: 38.9, eval_krw: 389 }] : null,
        today: view.today && { ...view.today, decision: { Trade: { regime: "up", share: 1, voters: ["codex-sol-6.2-high"] } }, instrument: btcUsMapping.up, afternoon: null } };
    }
    if (market === "Btc") {
      const view = await mockApi.getDashboard("Kr", "Live");
      const enabled = getConfig(mode, market).enabled;
      return { ...view, running_mode: enabled ? mode : null, chart: null, recent_trades: [],
        positions: enabled ? [{ code: "KRW-BTC", name: "비트코인", qty: "0.0072", avg_price: 138_500_000, current_price: 139_200_000, eval_krw: 1_002_240 }] : null,
        today: view.today && { ...view.today, status: "보유", can_resume: false, decision: { Trade: { regime: "up", share: 1, voters: ["codex-sol-6.2-high"] } }, instrument: btcInstrument, afternoon: null,
          reasons: ["간밤 현물 ETF 순유입과 미국 선물 강세로 장중 상승 지속을 예상해요."] } };
    }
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
      positions: enabled ? holdings(mode).positions : null,
      total_value_krw: enabled ? total_eval_krw : null, month_return_pct,
      today: {
        date, status: stopped[`Kr/${mode}`] ? "종료(사용자 중지)" : "대기", can_resume: enabled && stopped[`Kr/${mode}`] && mode === "Paper",
        resume_block: null, unrealized_pct: null, afternoon: "오전 계획 유지", budget_note: "투입금 1,020,000원 (설정 1,000,000원, 누적 손익 +20,000원)",
        decision: { Trade: { regime: "sideways", share: 0.75, voters: ["Sonnet", "Opus", "Astra"] } },
        instrument: { code: "069500", name: "KODEX 200", strategy: { kind: "RangeRevert", band_pct: 0.3 } },
        reasons: ["차익 실현에 따라 시가 근처에서 등락할 수 있어요."],
      },
      metrics: {
        total_eval: enabled ? total_eval_krw : null, total_eval_delta: enabled ? month_pnl : null, month_return_pct, month_pnl, month_target_pct: getConfig(mode).monthly_target_pct || null,
        today_realized, today_realized_pct: today_realized / getConfig(mode).daily_budget_krw * 100,
        cash: enabled ? cash_krw : null, cash_ratio: enabled ? cash_krw / total_eval_krw * 100 : null,
      },
      daily_pnl, plan_steps: steps(mode), today_trades, recent_trades: fills.slice(0, 4),
      connection: { system_ok: true, broker_ok: enabled ? true : null, detail: null },
    };
  },
  async getTrades(market: Market, mode: Mode, from: string, to: string) {
    const today = marketDate(market);
    return [today, shiftDate(today, -1), shiftDate(today, -2)]
      .filter((date) => from <= date && date <= to).flatMap((date) => market === "Us" ? usTrades(mode, date) : trades(mode, date));
  },
  async getComparison(_mode: Mode): Promise<ComparisonReport> {
    const o = (pnl: number, trades: number, wins: number) => ({ pnl, trades, wins });
    return {
      days: [
        { date: "2026-12-11", results: [o(1420, 1, 1), o(710, 1, 1), o(1427, 1, 1), o(713, 1, 1)], reason: null, backfilled: true, budget: 160_000 },
        { date: "2026-12-14", results: [o(-738, 1, 0), o(-738, 1, 0), o(718, 1, 1), o(718, 1, 1)], reason: null, backfilled: false, budget: 160_000 },
        { date: "2026-12-15", results: null, reason: "정오 Opus 5.5 High 판단 없음", backfilled: false, budget: 160_000 },
      ],
      totals: [
        { pnl: 682, trades: 2, wins: 1, worst_day: -738, max_drawdown: 738 },
        { pnl: -28, trades: 2, wins: 1, worst_day: -738, max_drawdown: 738 },
        { pnl: 2145, trades: 2, wins: 2, worst_day: 718, max_drawdown: 0 },
        { pnl: 1431, trades: 2, wins: 2, worst_day: 713, max_drawdown: 0 },
      ],
    };
  },
  async getAccuracy(market: Market, _mode: Mode): Promise<AccuracyReport> {
    const today = marketDate(market);
    const score = (model_id: string, hits: number, total: number) => ({ model_id, hits, total, accuracy: hits / total });
    return {
      window: 20, scored_days: 6, unscored_days: 1, ensemble: { hits: 3, total: 5 }, rest_days: 1,
      morning: [score("codex-sol-6.2-high", 4, 6), score("claude-opus-5-5", 3, 6), score("codex-astra-6.2-high", 2, 6)],
      morning_recent: [score("codex-sol-6.2-high", 4, 6), score("claude-opus-5-5", 3, 6), score("codex-astra-6.2-high", 2, 6)],
      midday: [score("claude-opus-5-5-high", 2, 3), score("codex-sol-6.2-high", 1, 3)],
      midday_recent: [score("claude-opus-5-5-high", 2, 3), score("codex-sol-6.2-high", 1, 3)],
      confidence: [{ label: "<0.4", hits: 2, total: 5 }, { label: "0.4–0.5", hits: 5, total: 9 }, { label: "0.5–0.6", hits: 2, total: 3 }, { label: "≥0.6", hits: 0, total: 1 }],
      days: [1, 2, 3, 4, 5, 6].map((n) => ({
        date: shiftDate(today, -n),
        picks: [["codex-sol-6.2-high", n % 2 ? "up" : "down"], ["claude-opus-5-5", "sideways"], ["codex-astra-6.2-high", n % 3 ? "down" : "up"]],
        decision: n === 4 ? null : n % 2 ? "up" : "down",
        actual: n % 3 ? "up" : "down",
        midday_picks: n <= 3 ? [["claude-opus-5-5-high", "up"], ["codex-sol-6.2-high", "sideways"]] : [],
        midday_actual: n <= 3 ? "up" : null,
      })),
    };
  },
  async getHoldings(market: Market, mode: Mode) {
    if (!getConfig(mode, market).enabled) throw new Error("엔진 꺼짐");
    const view = market === "Us" || market === "BtcUs" ? usHoldings(mode) : holdings(mode);
    return { ...view, engine_only: mode === "Live" && (market !== "Kr" || settings.kr_live_broker === "Toss") };
  },
  async getSystemLog(market: Market, mode: Mode, from: string, to: string, level?: EventLevel, service?: string, search?: string): Promise<SystemLogView> {
    const today = market === "Us" || market === "BtcUs" ? usEvents(mode) : events(mode);
    const inRange = today.filter(({ at }) => from <= at.slice(0, 10) && at.slice(0, 10) <= to);
    const term = search?.trim().toLowerCase();
    const enabled = getConfig(mode, market).enabled;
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
    return markets.flatMap((market) => modes.map((mode) => {
      const { enabled } = getConfig(mode, market);
      const toss = market === "Us" || market === "BtcUs" || (market === "Kr" && mode === "Live" && settings.kr_live_broker === "Toss");
      const has_keys = market === "Btc" ? hasUpbitKeys : toss ? hasTossKeys && (market !== "Kr" || hasKeys.Live) : hasKeys[mode];
      return { market, mode, enabled, status: enabled ? "Running" : "Off", has_keys } as EngineInfo;
    }));
  },
  async setEngineEnabled(market: Market, mode: Mode, enabled: boolean, confirmed: boolean) {
    if (mode === "Live" && enabled && !confirmed) throw new Error("확인 필요");
    getConfig(mode, market).enabled = enabled;
    return null;
  },
  async getAutostart() { return autostart; },
  async setAutostart(on: boolean) { autostart = on; },
  async getSettings() { return structuredClone(settings); },
  async saveSettings(next: Settings) {
    if (next.kr_live_broker !== settings.kr_live_broker && settings.engines.live.enabled) {
      throw new Error("설정을 저장하지 못했습니다: 국장 실전 엔진을 끈 뒤 증권사를 바꾸세요. 바꾸기 전 증권사에 남은 보유분은 직접 정리해야 합니다");
    }
    if (next.kr_live_order !== settings.kr_live_order && settings.engines.live.enabled) {
      throw new Error("설정을 저장하지 못했습니다: 국장 실전 엔진을 끈 뒤 매수 주문 방식·지정가 여유를 바꾸세요");
    }
    const enabled = markets.map((market) => [marketEngines(market).paper.enabled, marketEngines(market).live.enabled]);
    settings = structuredClone(next);
    markets.forEach((market, i) => {
      [marketEngines(market).paper.enabled, marketEngines(market).live.enabled] = enabled[i];
    });
  },
  async saveSlackWebhook(url: string) {
    if (url.trim() && !url.trim().startsWith("https://hooks.slack.com/")) throw new Error("Slack Webhook URL은 https://hooks.slack.com/ 으로 시작해야 합니다");
    slackSet = Boolean(url.trim());
  },
  async getSlackWebhookSet() {
    return slackSet;
  },
  async sendSlackTest() {
    if (!slackSet) throw new Error("Slack URL이 등록되지 않았습니다");
  },
  async saveKisCredentials(mode: Mode, key: string, secret: string, account: string) {
    if (!key.trim() || !secret.trim() || !/^\d{8}-\d{2}$/.test(account)) throw new Error("키와 계좌번호(12345678-01)를 확인해 주세요");
    hasKeys[mode] = true;
  },
  async saveUpbitCredentials(accessKey: string, secretKey: string) {
    if (!accessKey.trim() || !secretKey.trim()) throw new Error("업비트 Access Key와 Secret Key를 입력하세요");
    hasUpbitKeys = true;
  },
  async saveTossCredentials(clientId: string, clientSecret: string, account: string) {
    if (!clientId.trim() || !clientSecret.trim() || !/^[\d -]*\d[\d -]*$/.test(account)) throw new Error("클라이언트 ID·시크릿과 계좌번호를 확인해 주세요");
    hasTossKeys = true;
  },
  async stopToday(market: Market, mode: Mode) {
    if (!getConfig(mode, market).enabled) throw new Error("엔진 꺼짐");
    stopped[`${market}/${mode}`] = true;
  },
  async resumeTrading(_market: Market, _mode: Mode) {},
  async resumeTradingNow(market: Market, mode: Mode) {
    if (mode !== "Paper") throw new Error("실전 모드에서는 사용할 수 없습니다");
    if (!getConfig(mode, market).enabled || !stopped[`${market}/${mode}`]) throw new Error("거래를 재개할 수 없습니다");
    stopped[`${market}/${mode}`] = false;
    return "오늘 거래를 재개했습니다";
  },
};
