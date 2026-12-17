use crate::quantity::Quantity;
use chrono::NaiveTime;
use serde::{Deserialize, Serialize};

use crate::clock::parse_hm;
use crate::config::{RiskSettings, Times};
use crate::judgment::Regime;

#[derive(Debug, Clone, PartialEq)]
pub struct DayTimes {
    pub entry_start: NaiveTime,
    pub invalidation_until: NaiveTime,
    pub force_close: NaiveTime,
    pub sideways_entry_until: Option<NaiveTime>,
}

impl DayTimes {
    pub fn from(t: &Times) -> anyhow::Result<Self> {
        Ok(Self {
            entry_start: parse_hm(&t.entry_start)?,
            invalidation_until: parse_hm(&t.invalidation_until)?,
            force_close: parse_hm(&t.force_close)?,
            sideways_entry_until: t.sideways_entry_until.as_deref().map(parse_hm).transpose()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Holding {
    pub entry_price: f64,
    pub qty: Quantity,
}

pub struct RiskInput<'a> {
    pub now: NaiveTime,
    pub regime: Regime,
    pub holding: Option<&'a Holding>,
    pub last_price: f64,
    pub realized_pnl: f64,
    pub daily_budget: f64,
    pub index_open: f64,
    pub index_last: f64,
    /// OpenEntry 보유분의 진입 이후 최고 종가. None이면 트레일링 스톱을 보지 않는다.
    pub trailing_peak: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ExitReason {
    PerTradeStop,
    DailyLossLimit,
    Invalidated,
    ForceClose,
    UserStop,
    /// 전날 이월 보유분 정리
    Carryover,
    /// 전날 야간 보유분 아침 매도
    Overnight,
    /// 장중 재계획으로 종목을 갈아탐
    Replan,
    /// 이익 구간에서 최고 종가 대비 되돌림
    TrailingStop,
    HoldingTimeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum RiskVerdict {
    Ok,
    ExitPosition(ExitReason),
    EndDay(ExitReason),
}

// 임계 비교는 나눗셈 없는 곱셈 형태이며 경계값을 포함한다.
pub fn evaluate(i: &RiskInput, s: &RiskSettings, t: &DayTimes) -> RiskVerdict {
    if i.now >= t.force_close {
        return RiskVerdict::EndDay(ExitReason::ForceClose);
    }

    let unrealized = i.holding.map_or(0.0, |h| (i.last_price - h.entry_price) * h.qty.shares());
    if i.daily_budget > 0.0 && (i.realized_pnl + unrealized) * 100.0 <= -s.daily_loss_pct * i.daily_budget {
        return RiskVerdict::EndDay(ExitReason::DailyLossLimit);
    }

    if i.now <= t.invalidation_until && i.index_open > 0.0 {
        let chg = (i.index_last - i.index_open) * 100.0; // 시가 대비 변화율(%) × index_open
        let wrong = match i.regime {
            Regime::Up => chg <= -s.invalidation_move_pct * i.index_open,
            Regime::Down => chg >= s.invalidation_move_pct * i.index_open,
            Regime::Sideways => chg.abs() >= s.sideways_invalidation_pct * i.index_open,
        };
        if wrong {
            return RiskVerdict::EndDay(ExitReason::Invalidated);
        }
    }

    if let Some(h) = i.holding {
        if i.last_price * 100.0 <= h.entry_price * (100.0 - s.per_trade_stop_pct) {
            return RiskVerdict::ExitPosition(ExitReason::PerTradeStop);
        }
        if let Some(peak) = i.trailing_peak {
            let started = peak * 100.0 >= h.entry_price * (100.0 + s.trailing_start_pct);
            if started && i.last_price * 100.0 <= peak * (100.0 - s.trailing_pct) {
                return RiskVerdict::ExitPosition(ExitReason::TrailingStop);
            }
        }
    }

    RiskVerdict::Ok
}

pub fn monthly_halt(baseline_krw: f64, current_krw: f64, s: &RiskSettings) -> bool {
    current_krw * 100.0 <= baseline_krw * (100.0 - s.monthly_loss_pct)
}

pub fn exit_ko(e: ExitReason) -> &'static str {
    match e {
        ExitReason::PerTradeStop => "손절",
        ExitReason::DailyLossLimit => "일일 한도",
        ExitReason::Invalidated => "판단 틀림",
        ExitReason::ForceClose => "강제 정리",
        ExitReason::UserStop => "사용자 중지",
        ExitReason::Carryover => "이월 정리",
        ExitReason::Overnight => "야간 보유 정리",
        ExitReason::Replan => "갈아타기",
        ExitReason::TrailingStop => "익절(트레일링)",
        ExitReason::HoldingTimeout => "보유 시간 만료",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{RiskSettings, Settings};

    fn hm(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    fn times() -> DayTimes {
        DayTimes::from(&Settings::default().times).unwrap()
    }

    fn input<'a>(now: NaiveTime, regime: Regime, holding: Option<&'a Holding>, last: f64) -> RiskInput<'a> {
        RiskInput {
            now,
            regime,
            holding,
            last_price: last,
            realized_pnl: 0.0,
            daily_budget: 10_000_000.0,
            index_open: 1000.0,
            index_last: 1000.0,
            trailing_peak: None,
        }
    }

    #[test]
    fn trailing_stop_after_start_only() {
        let s = Settings::default().risk; // 시작 2%, 되돌림 1%
        let h = Holding { entry_price: 10000.0, qty: 1.into() };
        let v = |peak, last| {
            let mut i = input(hm(11, 0), Regime::Down, Some(&h), last);
            i.trailing_peak = peak;
            evaluate(&i, &s, &times())
        };
        assert_eq!(v(Some(10_150.0), 9_990.0), RiskVerdict::Ok, "시작 전 출렁임은 팔지 않는다");
        assert_eq!(v(Some(10_300.0), 10_197.0), RiskVerdict::ExitPosition(ExitReason::TrailingStop));
        assert_eq!(v(Some(10_300.0), 10_200.0), RiskVerdict::Ok);
        assert_eq!(v(None, 10_000.0), RiskVerdict::Ok);
    }

    #[test]
    fn risk_settings_without_trailing_fields_use_defaults() {
        let s: RiskSettings = serde_json::from_str(r#"{"per_trade_stop_pct":1.5,"daily_loss_pct":2.0,"invalidation_move_pct":1.5,"sideways_invalidation_pct":2.0,"monthly_loss_pct":8.0,"max_entries_per_day":3}"#).unwrap();
        assert_eq!((s.trailing_start_pct, s.trailing_pct), (2.0, 1.0));
    }

    #[test]
    fn per_trade_stop_triggers_at_threshold() {
        let s = Settings::default().risk;
        let h = Holding { entry_price: 10000.0, qty: 1.into() };
        let v = |last| evaluate(&input(hm(11, 0), Regime::Up, Some(&h), last), &s, &times());
        assert_eq!(v(9850.0), RiskVerdict::ExitPosition(ExitReason::PerTradeStop));
        assert_eq!(v(9851.0), RiskVerdict::Ok);
    }

    #[test]
    fn invalidation_depends_on_regime() {
        let s = Settings::default().risk;
        let v = |now, regime| {
            let mut i = input(now, regime, None, 10000.0);
            i.index_last = 993.0;
            evaluate(&i, &s, &times())
        };
        assert_eq!(v(hm(9, 40), Regime::Up), RiskVerdict::EndDay(ExitReason::Invalidated));
        assert_eq!(v(hm(9, 40), Regime::Sideways), RiskVerdict::Ok);
        assert_eq!(v(hm(10, 1), Regime::Up), RiskVerdict::Ok);

        let up = |regime, last| {
            let mut i = input(hm(9, 40), regime, None, 10000.0);
            i.index_last = last;
            evaluate(&i, &s, &times())
        };
        assert_eq!(up(Regime::Down, 1007.0), RiskVerdict::EndDay(ExitReason::Invalidated));
        assert_eq!(up(Regime::Sideways, 1010.0), RiskVerdict::EndDay(ExitReason::Invalidated));
    }

    #[test]
    fn force_close_wins() {
        let s = Settings::default().risk;
        let h = Holding { entry_price: 10000.0, qty: 1000.into() };
        let mut i = input(hm(15, 15), Regime::Up, Some(&h), 9000.0);
        i.realized_pnl = -1_000_000.0;
        assert_eq!(evaluate(&i, &s, &times()), RiskVerdict::EndDay(ExitReason::ForceClose));
    }

    #[test]
    fn daily_loss_counts_unrealized_and_ignores_zero_budget() {
        let s = Settings::default().risk;
        let h = Holding { entry_price: 10000.0, qty: 100.into() };
        let mut i = input(hm(11, 0), Regime::Up, Some(&h), 9000.0);
        i.daily_budget = 5_000_000.0; // 한도 100,000, 미실현 -100,000
        assert_eq!(evaluate(&i, &s, &times()), RiskVerdict::EndDay(ExitReason::DailyLossLimit));
        i.last_price = 9001.0;
        assert_eq!(evaluate(&i, &s, &times()), RiskVerdict::ExitPosition(ExitReason::PerTradeStop));
        i.daily_budget = 0.0;
        i.last_price = 9900.0;
        i.realized_pnl = -1.0;
        assert_eq!(evaluate(&i, &s, &times()), RiskVerdict::Ok);
    }

    #[test]
    fn monthly_halt_threshold() {
        let s = Settings::default().risk;
        assert!(monthly_halt(10_000_000.0, 9_200_000.0, &s));
        assert!(!monthly_halt(10_000_000.0, 9_200_001.0, &s));
    }
}
