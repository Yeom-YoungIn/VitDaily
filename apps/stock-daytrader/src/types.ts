export type Mode = "Paper" | "Live";
export type Regime = "up" | "down" | "sideways";
export type RestReason =
  | "NoJudgments" | "Halted" | "StoppedByUser" | "NotTradingDay" | "StartedLate" | "NoBudget" | "DataError"
  | { LowShare: { share: number } };
export type Decision =
  | { Trade: { regime: Regime; share: number; voters: string[] } }
  | { Rest: { reason: RestReason } };
export type Strategy = "OpenEntry" | { RangeRevert: { band_pct: number } };
export interface Instrument { code: string; strategy: Strategy }

export interface TodayView {
  date: string;
  decision: Decision;
  instrument: Instrument | null;
  reasons: string[];
  status: string;
  unrealized_pct: number | null;
  afternoon: string | null;
  can_resume: boolean;
  resume_block: string | null;
}
export interface DayRow { date: string; pnl_pct: number | null; label: string; hit: boolean | null; exit_reason: string | null }
export interface DashboardView {
  mode: Mode;
  running_mode: Mode | null;
  total_value_krw: number | null;
  month_return_pct: number | null;
  halted: boolean;
  today: TodayView | null;
  days: DayRow[];
  last_error: string | null;
}

export interface EngineSettings { enabled: boolean; daily_budget_krw: number }
export interface Settings {
  engines: { paper: EngineSettings; live: EngineSettings };
  vote: { window_days: number; top_k: number; min_share: number; use_confidence: boolean };
  risk: {
    per_trade_stop_pct: number;
    daily_loss_pct: number;
    invalidation_move_pct: number;
    sideways_invalidation_pct: number;
    monthly_loss_pct: number;
    max_entries_per_day: number;
  };
  [rest: string]: unknown;
}
