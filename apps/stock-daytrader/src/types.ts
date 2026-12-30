export type Mode = "Paper" | "Live";
/** Btc: 업비트 KRW-BTC(한국 시간·원), BtcUs: 토스 비트코인 ETF(미국 동부·달러) */
export type Market = "Kr" | "Us" | "Btc" | "BtcUs";
export type TradingMode = Mode;
export type Regime = "up" | "down" | "sideways";
export type RestReason =
  | "NoJudgments" | "Halted" | "StoppedByUser" | "NotTradingDay" | "StartedLate" | "NoBudget" | "DataError" | "BudgetBelowOneShare"
  | { LowShare: { share: number } }
  | { WeakEvidence: { weak: number; total: number } }
  | { SidewaysVote: { share: number; voters: string[]; instrument: Instrument } }
  | { RegimeRest: { regime: Regime } };
export type Decision =
  | { Trade: { regime: Regime; share: number; voters: string[] } }
  | { Rest: { reason: RestReason } };
// Rust `StrategyKind`가 `#[serde(tag = "kind")]`로 직렬화되는 모양
export type Strategy = { kind: "OpenEntry" } | { kind: "RangeRevert"; band_pct: number } | { kind: "OpeningRangeBreakout"; minutes: number };
export interface Instrument { code: string; name: string; strategy: Strategy }

export interface TodayView {
  monthly_loss_notice?: string;
  date: string;
  decision: Decision;
  instrument: Instrument | null;
  reasons: string[];
  status: string;
  unrealized_pct: number | null;
  afternoon: string | null;
  /** 오늘 계획 투입금(손익 반영) 한 줄 */
  budget_note: string;
  can_resume: boolean;
  resume_block: string | null;
}
export interface DayRow { date: string; pnl_pct: number | null; label: string; hit: boolean | null; exit_reason: string | null }
export interface ChartView {
  code: string;
  name: string;
  /** "HH:MM:SS" */
  updated_at: string;
  bars: { time: string; open: number; high: number; low: number; close: number; volume: number }[];
  lines: { label: string; price: number }[];
  fills: { side: "Buy" | "Sell"; code: string; qty: number | string; price: number; time: string }[];
}

export interface DashboardView {
  mode: Mode;
  chart: ChartView | null;
  running_mode: Mode | null;
  total_value_krw: number | null;
  month_return_pct: number | null;
  halted: boolean;
  today: TodayView | null;
  days: DayRow[];
  last_error: string | null;
  /** 엔진이 받아 둔 잔고의 보유 종목. 잔고를 모르면 null */
  positions: Position[] | null;
  /** 미장: 달러 → 원 당일 환율 */
  fx_krw?: number;
  /** 미장: 현지 시각에 더하면 한국 시간이 되는 분 */
  kst_offset_minutes?: number;
  metrics: {
    total_eval: number | null;
    total_eval_delta: number | null;
    month_return_pct: number | null;
    month_pnl: number | null;
    /** 월 목표 수익률(%). 목표가 0이면 null */
    month_target_pct: number | null;
    today_realized: number | null;
    today_realized_pct: number | null;
    cash: number | null;
    cash_ratio: number | null;
  };
  daily_pnl: { date: string; pnl: number; no_trade: string | null }[];
  plan_steps: PlanStep[];
  today_trades: TodayTradesView;
  recent_trades: TradeRow[];
  connection: { system_ok: boolean | null; broker_ok: boolean | null; detail: string | null };
}

export interface PlanStep {
  key: string;
  title: string;
  time: string;
  state: "Done" | "Running" | "Stopped" | "Pending";
  /** 미장: 단계 시각의 한국 시간 */
  kst_time?: string;
  judgments: {
    decision_label: string;
    share: number | null;
    models: { model_id: string; regime: Regime | null; confidence: number | null; reasons: string[] }[];
  } | null;
}

export interface TodayTradesView {
  buy_count: number;
  sell_count: number;
  buy_amount: number;
  sell_amount: number;
  hourly: { hour: number; buy: number; sell: number }[];
}

export interface TradeRow {
  at: string;
  code: string;
  name: string;
  side: "Buy" | "Sell";
  qty: number | string;
  price: number;
  amount: number;
  realized_pnl: number | null;
  exit_reason?: string | null;
  status: string;
}

export interface Position {
  code: string;
  name: string;
  qty: number | string;
  avg_price: number;
  current_price: number;
  eval_krw: number;
}

export interface HoldingsView {
  positions: Position[];
  cash_krw: number;
  total_eval_krw: number;
  /** 미장: 달러 → 원 당일 환율 */
  fx_krw?: number;
  /** 토스: 보유 종목은 자동매매 장부 수량만, 예수금·총평가는 계좌 전체 */
  engine_only?: boolean;
}

export type EventLevel = "INFO" | "WARN" | "ERROR";
export interface SystemEvent {
  at: string;
  level: EventLevel;
  service: string;
  message: string;
  detail: string | null;
}
export interface EventCounts { info: number; warn: number; error: number }
export interface ServiceStatus { name: string; ok: boolean | null; detail: string | null }
export interface SystemLogView {
  events: SystemEvent[];
  counts: EventCounts;
  today_counts: EventCounts;
  api_latency_ms: number | null;
  services: ServiceStatus[];
  engine_status: EngineStatus;
}

export type EngineStatus = "Off" | "Starting" | "Running" | "Stopping" | { Failed: string };
export interface EngineInfo { market: Market; mode: Mode; enabled: boolean; status: EngineStatus; has_keys: boolean }

export interface RiskSettings {
  per_trade_stop_pct: number;
  daily_loss_pct: number;
  invalidation_move_pct: number;
  sideways_invalidation_pct: number;
  monthly_loss_pct: number;
  max_entries_per_day: number;
  trailing_start_pct: number;
  trailing_pct: number;
  buy_retry_cooldown_min: number;
  /** 판단 틀림 조건이 이만큼 연속한 분봉에서 이어져야 정리한다 */
  invalidation_confirm_bars: number;
  /** 정오 재계획 뒤 그 시점 지수를 기준으로 판단 틀림을 계속 본다 */
  invalidation_rebase: boolean;
  shadow_hold_minutes: number;
  shadow_min_gap: number;
}
/** 비트코인 엔진 설정(업비트·ETF 같은 형식) */
export interface BtcSettings {
  engines: { paper: EngineSettings; live: EngineSettings };
  times: Record<string, string>;
  regime_threshold_pct: number;
  rest_regimes: Regime[];
  volume: { lookback_days: number; window_min: number; min_ratio: number };
  /** 월 손실 한도 기준 금액(업비트 원, ETF 달러). 0이면 거래하지 않는다 */
  monthly_base: number;
}
export interface Mapping { up: Instrument; down: Instrument; sideways: Instrument }
export interface EngineSettings { enabled: boolean; rest_on_sideways?: boolean; rest_on_weak_evidence: boolean; daily_budget_krw: number; monthly_target_pct: number; mapping: Mapping; risk: RiskSettings }
export interface Settings {
  engines: { paper: EngineSettings; live: EngineSettings };
  /** 미장 설정. 시각은 미국 동부, 투입금은 달러 */
  us: { paper_index_code: string; engines: { paper: EngineSettings; live: EngineSettings }; times: Record<string, string>; monthly_base_usd: number; fractional_buffer_pct: number; fractional_min_usd: number; [key: string]: unknown };
  times: { day_close: string; [key: string]: string };
  /** 업비트 KRW-BTC. 시각은 한국 시간, 투입금은 원 */
  btc: BtcSettings;
  /** 토스 비트코인 ETF. 시각은 미국 동부, 투입금은 달러 */
  btc_us: BtcSettings;
  /** 국장 실전 증권사. 엔진이 꺼져 있을 때만 바꿀 수 있다 */
  kr_live_broker: "Kis" | "Toss";
  us_paper: { cash_usd: number; fee_rate: number };
  btc_us_paper: { cash_usd: number; fee_rate: number };
  btc_paper: { cash_krw: number; fee_rate: number };
  /** 국장 실전 매수 주문 방식(매도는 항상 시장가). 엔진이 꺼져 있을 때만 바꿀 수 있다 */
  kr_live_order: "Market" | "Limit";
  kr_afternoon_hold_minutes: number;
  /** 지정가 매수 여유(%). 일반 종목 */
  kr_limit_offset_pct: number;
  /** 지정가 매수 여유(%). 이름에 "레버리지"·"2X"가 들어간 종목 */
  kr_limit_offset_leverage_pct: number;
  vote: { window_days: number; top_k: number; min_share: number; use_confidence: boolean };
  [rest: string]: unknown;
}

export interface ModelScore { model_id: string; hits: number; total: number; accuracy: number }
export interface AccuracyDay {
  date: string;
  picks: [string, Regime][];
  sideways_rest?: boolean;
  /** 유효한 오전 예측 */
  decision: Regime | null;
  actual: Regime;
  midday_picks: [string, Regime][];
  midday_actual: Regime | null;
}
export interface AccuracyReport {
  window: number;
  scored_days: number;
  unscored_days: number;
  ensemble: { hits: number; total: number };
  rest_days: number;
  morning: ModelScore[];
  morning_recent: ModelScore[];
  midday: ModelScore[];
  midday_recent: ModelScore[];
  confidence: { label: string; hits: number; total: number }[];
  days: AccuracyDay[];
}

export interface BestTrade { buy_time: string; buy_price: number; sell_time: string; sell_price: number; return_pct: number }
export interface ActualTrade {
  entry_time: string; entry_price: number; exit_time: string | null; exit_price: number | null;
  return_pct: number | null; exit_reason: string | null; pnl_krw: number;
}
export interface RuleResult { label: string; pnl_krw: number; exit_reason: string | null }
export interface ShadowComparison {
  score_index: number | null; execution_index: number | null; execution_return_pct: number | null; close_time: string;
  afternoon: boolean; regime: Regime | null; vote_share: number | null; forecasts: number;
  probability: number | null; gap: number | null; min_gap: number;
  baseline: number | null; filtered_pnl: number | null; rest_pnl: number | null;
  single_pnl: number | null; timed_pnl: number | null; hold_minutes: number;
  one_x_pnl: number | null; two_x_pnl: number | null;
  models: { model: string; pnl: number | null; contribution: number | null }[];
}
/** 정오에 종목을 바꾼 날만 오전·오후 두 구간이고 label이 있다. */
export interface RetroSegment {
  label: string | null; code: string; name: string; regime: Regime;
  bars: ChartView["bars"]; fills: ChartView["fills"];
  best: BestTrade | null; actual: ActualTrade | null; missed_pct: number | null; rules: RuleResult[];
}
export interface Retro {
  shadow?: ShadowComparison[];
  date: string; segments: RetroSegment[];
  rest: RestReason | null;
  instruments: InstrumentOutcome[]; midday: MiddayReview | null; issues: OpsIssue[]; scoring: Scoring;
}
export interface JudgmentPick { model: string; regime: Regime; confidence: number | null; hit: boolean | null; replan_hit: boolean | null }
export interface Scoring {
  morning: JudgmentPick[]; morning_decision: Regime | null; actual: Regime | null;
  midday: JudgmentPick[]; midday_decision: Regime | null; midday_actual: Regime | null; replan_actual: Regime | null; midday_outcome: string | null;
}
export interface InstrumentOutcome {
  regime: Regime; code: string; name: string;
  strategy_pnl_krw: number | null; strategy_exit: string | null; hold_pnl_krw: number | null;
}
export interface MiddayReview { morning_kept_pnl_krw: number | null; actual_pnl_krw: number }
export interface OpsIssue { level: EventLevel; service: string; message: string; count: number; first: string; last: string }
export interface RetroCause { stage: string; text: string }
export interface RetroNote {
  model: string; written_at: string; summary: string; judgment_review: string; causes: RetroCause[];
  /** 옛 형식 회고에만 있다 */
  buy_reason: string | null; sell_reason: string | null; suggestions: string[];
}
export interface ModeSummary {
  mode: Mode; morning: string; midday: string | null; buys: number; sells: number;
  realized_pnl_krw: number; order_failures: number; top_failure: string | null; exit: string | null;
}
export interface RetroView { retro: Retro; notes: RetroNote[]; modes: ModeSummary[] }

export interface ComparisonOutcome { pnl: number; trades: number; wins: number }

export interface ComparisonDay {
  date: string;
  results: [ComparisonOutcome, ComparisonOutcome, ComparisonOutcome, ComparisonOutcome] | null;
  reason: string | null;
  backfilled: boolean;
  budget: number;
}

export interface ComparisonTotal { pnl: number; trades: number; wins: number; worst_day: number | null; max_drawdown: number }

export interface ComparisonReport { days: ComparisonDay[]; totals: ComparisonTotal[] }
