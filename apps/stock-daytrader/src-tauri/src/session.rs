use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::broker::{Fill, Side};
use crate::config::{Instrument, RiskSettings};
use crate::judgment::Regime;
use crate::risk::{evaluate, DayTimes, ExitReason, Holding, RiskInput, RiskVerdict};
use crate::strategy::{build_strategy, Bar, BarContext, Signal, Strategy};
use crate::vote::Decision;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DayPlan {
    pub date: NaiveDate,
    pub decision: Decision,
    /// `Rest`이면 None
    pub instrument: Option<Instrument>,
    pub budget_krw: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Action {
    Buy { code: String, qty: u64 },
    Sell { code: String, qty: u64, reason: Option<ExitReason> },
}

/// 하루 상태 기계. I/O와 시계 없이 bar·fill만으로 움직인다(백테스트 재사용).
pub struct DaySession {
    plan: DayPlan,
    risk: RiskSettings,
    times: DayTimes,
    exit_only: bool,
    /// Trade이고 종목이 있을 때만 Some
    strategy: Option<(Regime, Box<dyn Strategy>)>,
    /// 전날 이월 보유분. 당일 위험 판정·손익과 분리하고, 다 팔릴 때까지 진입하지 않는다.
    carry: Option<(String, Holding)>,
    carry_pnl: f64,
    holding: Option<(String, Holding)>,
    /// (주문, 남은 체결 수량). 전량 체결되거나 실패해야 풀린다.
    pending: Option<(Action, u64)>,
    /// 매도를 결정했으면 보유가 0이 될 때까지 유지한다(실패·일부 체결 재시도).
    exiting: Option<Option<ExitReason>>,
    ended: Option<ExitReason>,
    entries: u32,
    /// 결과를 모르는 매수가 있으면 이중 진입을 막으려고 그날 신규 진입을 끊는다.
    entries_blocked: bool,
    realized: f64,
    fills: Vec<Fill>,
    day_open: Option<f64>,
}

impl DaySession {
    pub fn new(plan: DayPlan, risk: RiskSettings, times: DayTimes, exit_only: bool) -> Self {
        let strategy = match (&plan.decision, &plan.instrument) {
            (Decision::Trade { regime, .. }, Some(i)) => Some((*regime, build_strategy(&i.strategy))),
            _ => None,
        };
        Self {
            plan,
            risk,
            times,
            exit_only,
            strategy,
            carry: None,
            carry_pnl: 0.0,
            holding: None,
            pending: None,
            exiting: None,
            ended: None,
            entries: 0,
            entries_blocked: false,
            realized: 0.0,
            fills: Vec::new(),
            day_open: None,
        }
    }

    pub fn on_bar(&mut self, bar: &Bar, index_open: f64, index_last: f64) -> Vec<Action> {
        if !(bar.close.is_finite() && bar.close > 0.0) {
            log::warn!("skip bar with invalid close {} at {}", bar.close, bar.time);
            return vec![];
        }
        let open = if bar.open.is_finite() && bar.open > 0.0 { bar.open } else { bar.close };
        let day_open = *self.day_open.get_or_insert(open);

        // Rest 날에는 판단 틀림을 볼 regime이 없으므로 index_open을 0으로 넘겨 그 검사만 건너뛴다.
        let (regime, index_open) = match &self.strategy {
            Some((r, _)) => (*r, index_open),
            None => (Regime::Sideways, 0.0),
        };
        let verdict = evaluate(
            &RiskInput {
                now: bar.time,
                regime,
                holding: self.holding.as_ref().map(|(_, h)| h),
                last_price: bar.close,
                realized_pnl: self.realized,
                daily_budget: self.plan.budget_krw as f64,
                index_open,
                index_last,
            },
            &self.risk,
            &self.times,
        );
        if let RiskVerdict::EndDay(r) = verdict {
            self.ended.get_or_insert(r);
        }
        if self.pending.is_some() {
            return vec![];
        }
        if self.carry.is_some() {
            return self.sell_carry();
        }

        let ctx = |holding| BarContext { holding, day_open, entry_start: self.times.entry_start };
        if self.holding.is_some() {
            let reason = match verdict {
                RiskVerdict::EndDay(r) | RiskVerdict::ExitPosition(r) => Some(Some(r)),
                RiskVerdict::Ok if self.exiting.is_some() => self.exiting,
                RiskVerdict::Ok if self.ended.is_some() => Some(self.ended),
                RiskVerdict::Ok if self.exit_only => Some(None),
                RiskVerdict::Ok => match &mut self.strategy {
                    Some((_, s)) => (s.on_bar(bar, &ctx(true)) == Signal::Exit).then_some(None),
                    None => Some(None),
                },
            };
            return reason.map(|r| self.sell(r)).unwrap_or_default();
        }

        // OpenEntry는 Enter를 내는 순간 소진되므로 실제로 진입할 수 있을 때만 전략을 부른다.
        let qty = ((self.plan.budget_krw as f64 + self.realized.min(0.0)) / bar.close).floor();
        if self.ended.is_some()
            || self.exit_only
            || self.entries_blocked
            || self.entries >= self.risk.max_entries_per_day
            || qty < 1.0
        {
            return vec![];
        }
        let (Some((_, s)), Some(i)) = (&mut self.strategy, &self.plan.instrument) else {
            return vec![];
        };
        if s.on_bar(bar, &ctx(false)) != Signal::Enter {
            return vec![];
        }
        self.entries += 1;
        self.issue(Action::Buy { code: i.code.clone(), qty: qty as u64 })
    }

    fn issue(&mut self, a: Action) -> Vec<Action> {
        let qty = match &a {
            Action::Buy { qty, .. } | Action::Sell { qty, .. } => *qty,
        };
        self.pending = Some((a.clone(), qty));
        vec![a]
    }

    fn sell(&mut self, reason: Option<ExitReason>) -> Vec<Action> {
        let Some((code, h)) = &self.holding else { return vec![] };
        let a = Action::Sell { code: code.clone(), qty: h.qty, reason };
        self.exiting = Some(reason);
        self.issue(a)
    }

    fn sell_carry(&mut self) -> Vec<Action> {
        let Some((code, h)) = &self.carry else { return vec![] };
        let a = Action::Sell { code: code.clone(), qty: h.qty, reason: Some(ExitReason::Carryover) };
        self.issue(a)
    }

    /// 대기 주문·보유 어디에도 맞지 않아 무시한 체결이면 false
    pub fn on_fill(&mut self, fill: &Fill) -> bool {
        let code = fill.code.as_str();
        let pending_match = matches!(&self.pending, Some((Action::Buy { code: c, .. }, _)) if fill.side == Side::Buy && c == code)
            || matches!(&self.pending, Some((Action::Sell { code: c, .. }, _)) if fill.side == Side::Sell && c == code);
        let applied = match fill.side {
            Side::Sell => {
                if let Some((_, h)) = self.carry.as_mut().filter(|(c, _)| c == code) {
                    let q = fill.qty.min(h.qty);
                    self.carry_pnl += (fill.price - h.entry_price) * q as f64;
                    h.qty -= q;
                    if h.qty == 0 {
                        self.carry = None;
                    }
                    true
                } else if let Some((_, h)) = self.holding.as_mut().filter(|(c, _)| c == code) {
                    let q = fill.qty.min(h.qty);
                    self.realized += (fill.price - h.entry_price) * q as f64;
                    h.qty -= q;
                    if h.qty == 0 {
                        self.holding = None;
                        self.exiting = None;
                    }
                    true
                } else {
                    false
                }
            }
            Side::Buy => match &mut self.holding {
                Some((c, h)) if c == code => {
                    h.entry_price = (h.entry_price * h.qty as f64 + fill.price * fill.qty as f64) / (h.qty + fill.qty) as f64;
                    h.qty += fill.qty;
                    true
                }
                // 실패 처리 뒤 늦게 온 계획 종목 매수도 실제 보유이므로 관리한다.
                None if pending_match || self.plan.instrument.as_ref().is_some_and(|i| i.code == code) => {
                    self.holding = Some((fill.code.clone(), Holding { entry_price: fill.price, qty: fill.qty }));
                    true
                }
                _ => false,
            },
        };
        if !applied {
            log::warn!("ignore fill matching neither pending order nor holding: {fill:?}");
            return false;
        }
        self.fills.push(fill.clone());
        if pending_match {
            if let Some((_, left)) = &mut self.pending {
                *left = left.saturating_sub(fill.qty);
                if *left == 0 {
                    self.pending = None;
                }
            }
        }
        true
    }

    pub fn on_order_failed(&mut self, action: &Action) {
        // 일부라도 체결된 매수는 진입으로 센다.
        let untouched = matches!(&self.pending, Some((Action::Buy { qty, .. }, left)) if left == qty);
        self.pending = None;
        if matches!(action, Action::Buy { .. }) && untouched {
            self.entries = self.entries.saturating_sub(1);
        }
    }

    pub fn user_stop(&mut self) -> Vec<Action> {
        self.ended.get_or_insert(ExitReason::UserStop);
        if self.pending.is_some() {
            return vec![];
        }
        if self.carry.is_some() {
            return self.sell_carry();
        }
        self.sell(Some(ExitReason::UserStop))
    }

    pub fn adopt_holding(&mut self, code: &str, h: Holding) {
        self.carry = Some((code.to_string(), h));
    }

    pub fn block_entries(&mut self) {
        self.entries_blocked = true;
    }

    pub fn plan(&self) -> &DayPlan {
        &self.plan
    }

    /// 아직 정리되지 않은 이월 보유분
    pub fn carry(&self) -> Option<(&str, &Holding)> {
        self.carry.as_ref().map(|(c, h)| (c.as_str(), h))
    }

    /// 당일 포지션(이월분 제외)
    pub fn holding(&self) -> Option<(&str, &Holding)> {
        self.holding.as_ref().map(|(c, h)| (c.as_str(), h))
    }

    pub fn ended(&self) -> Option<ExitReason> {
        self.ended
    }

    /// 이월 보유분 정리 손익. 당일 실현 손익(일일 한도·수량)과 섞지 않는다.
    pub fn carryover_pnl(&self) -> f64 {
        self.carry_pnl
    }

    pub fn realized_pnl(&self) -> f64 {
        self.realized
    }

    pub fn fills(&self) -> &[Fill] {
        &self.fills
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;
    use crate::strategy::StrategyKind;
    use chrono::NaiveTime;

    const CODE: &str = "122630";

    fn t(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    fn bar(time: NaiveTime, close: f64) -> Bar {
        Bar { time, open: close, high: close, low: close, close, volume: 1 }
    }

    fn session(strategy: StrategyKind, exit_only: bool) -> DaySession {
        let s = Settings::default();
        let plan = DayPlan {
            date: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            decision: Decision::Trade { regime: Regime::Up, share: 1.0, voters: vec!["a".into()] },
            instrument: Some(Instrument { code: CODE.into(), strategy }),
            budget_krw: 1_000_000,
        };
        DaySession::new(plan, s.risk, DayTimes::from(&s.times).unwrap(), exit_only)
    }

    fn step(s: &mut DaySession, time: NaiveTime, close: f64) -> Vec<Action> {
        s.on_bar(&bar(time, close), 1000.0, 1000.0)
    }

    fn fill(side: Side, qty: u64, price: f64, time: NaiveTime) -> Fill {
        Fill { side, code: CODE.into(), qty, price, time }
    }

    fn sell(qty: u64, reason: Option<ExitReason>) -> Action {
        Action::Sell { code: CODE.into(), qty, reason }
    }

    fn entered(strategy: StrategyKind) -> DaySession {
        let mut s = session(strategy, false);
        assert_eq!(step(&mut s, t(9, 5), 10_000.0), vec![Action::Buy { code: CODE.into(), qty: 100 }]);
        s.on_fill(&fill(Side::Buy, 100, 10_000.0, t(9, 5)));
        s
    }

    #[test]
    fn enters_then_force_closes() {
        let mut s = entered(StrategyKind::OpenEntry);
        assert_eq!(step(&mut s, t(15, 14), 10_000.0), vec![]);
        assert_eq!(step(&mut s, t(15, 15), 10_000.0), vec![sell(100, Some(ExitReason::ForceClose))]);
    }

    #[test]
    fn gap_through_stop_uses_fill_price_and_hits_daily_limit() {
        // RangeRevert는 평탄해지면 다시 진입하려 하므로 일일 한도가 진입을 막는지 드러난다.
        let mut s = session(StrategyKind::RangeRevert { band_pct: 0.3 }, false);
        let first = Bar { open: 10_100.0, ..bar(t(9, 5), 10_000.0) };
        assert_eq!(s.on_bar(&first, 1000.0, 1000.0), vec![Action::Buy { code: CODE.into(), qty: 100 }]);
        s.on_fill(&fill(Side::Buy, 100, 10_000.0, t(9, 5)));

        let a = step(&mut s, t(9, 6), 9_700.0);
        assert!(matches!(a.as_slice(), [Action::Sell { qty: 100, .. }]), "{a:?}");
        s.on_fill(&fill(Side::Sell, 100, 9_700.0, t(9, 6)));
        assert_eq!(s.realized_pnl(), -30_000.0);

        assert_eq!(step(&mut s, t(9, 7), 9_700.0), vec![]);
        assert_eq!(s.ended(), Some(ExitReason::DailyLossLimit));
        assert_eq!(step(&mut s, t(9, 8), 9_700.0), vec![]);
        assert_eq!(s.fills().len(), 2);
    }

    #[test]
    fn failed_sell_is_retried_next_bar() {
        let mut s = entered(StrategyKind::OpenEntry);
        let a = step(&mut s, t(15, 15), 10_000.0);
        assert_eq!(a, vec![sell(100, Some(ExitReason::ForceClose))]);
        s.on_order_failed(&a[0]);
        assert_eq!(step(&mut s, t(15, 16), 10_000.0), vec![sell(100, Some(ExitReason::ForceClose))]);
    }

    #[test]
    fn partial_sell_waits_for_remainder_until_failed() {
        let mut s = entered(StrategyKind::OpenEntry);
        let a = step(&mut s, t(15, 15), 10_000.0);
        s.on_fill(&fill(Side::Sell, 40, 10_100.0, t(15, 16)));
        assert_eq!(s.realized_pnl(), 4_000.0);
        assert_eq!(step(&mut s, t(15, 16), 10_000.0), vec![], "원 주문의 잔량이 아직 살아 있다");
        s.on_order_failed(&a[0]);
        assert_eq!(step(&mut s, t(15, 17), 10_000.0), vec![sell(60, Some(ExitReason::ForceClose))]);
    }

    #[test]
    fn exit_only_never_buys() {
        let mut s = session(StrategyKind::OpenEntry, true);
        assert_eq!(step(&mut s, t(9, 5), 10_000.0), vec![]);
        s.adopt_holding(CODE, Holding { entry_price: 10_000.0, qty: 50 });
        assert_eq!(step(&mut s, t(9, 6), 10_000.0), vec![sell(50, Some(ExitReason::Carryover))]);
    }

    #[test]
    fn carryover_is_sold_first_and_kept_out_of_today() {
        let s0 = Settings::default();
        let plan = DayPlan {
            date: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            decision: Decision::Trade { regime: Regime::Down, share: 1.0, voters: vec!["a".into()] },
            instrument: Some(Instrument { code: "252670".into(), strategy: StrategyKind::OpenEntry }),
            budget_krw: 1_000_000,
        };
        let mut s = DaySession::new(plan, s0.risk, DayTimes::from(&s0.times).unwrap(), false);
        s.adopt_holding(CODE, Holding { entry_price: 10_000.0, qty: 50 });

        // 분봉은 계획 종목(252670)의 것이다. 이월분 평가에 쓰면 가짜 손익이 난다.
        assert_eq!(step(&mut s, t(9, 1), 20_000.0), vec![sell(50, Some(ExitReason::Carryover))]);
        s.on_fill(&fill(Side::Sell, 20, 9_000.0, t(9, 1)));
        assert_eq!(step(&mut s, t(9, 5), 20_000.0), vec![], "이월분이 남아 있으면 진입하지 않는다");
        s.on_fill(&fill(Side::Sell, 30, 9_000.0, t(9, 5)));

        assert_eq!(s.carryover_pnl(), -50_000.0);
        assert_eq!(s.realized_pnl(), 0.0);
        assert_eq!(s.ended(), None);
        assert_eq!(step(&mut s, t(9, 6), 20_000.0), vec![Action::Buy { code: "252670".into(), qty: 50 }]);
    }

    #[test]
    fn late_buy_fill_after_failure_is_managed() {
        let mut s = session(StrategyKind::OpenEntry, false);
        let a = step(&mut s, t(9, 5), 10_000.0);
        s.on_order_failed(&a[0]);
        s.on_fill(&fill(Side::Buy, 100, 10_000.0, t(9, 8)));
        assert_eq!(s.fills().len(), 1);
        assert_eq!(step(&mut s, t(15, 15), 10_000.0), vec![sell(100, Some(ExitReason::ForceClose))]);
    }

    #[test]
    fn fill_of_unknown_code_is_ignored() {
        let mut s = entered(StrategyKind::OpenEntry);
        step(&mut s, t(15, 15), 10_000.0);
        assert!(!s.on_fill(&Fill { code: "999999".into(), ..fill(Side::Sell, 100, 10_000.0, t(15, 15)) }), "무시한 체결은 호출자에게 알린다");
        assert_eq!(s.fills().len(), 1);
        assert_eq!(step(&mut s, t(15, 16), 10_000.0), vec![], "원 매도 주문은 아직 대기 중이다");
    }

    #[test]
    fn bad_close_is_skipped() {
        let mut s = entered(StrategyKind::OpenEntry);
        assert_eq!(step(&mut s, t(9, 6), 0.0), vec![]);
        assert_eq!(step(&mut s, t(9, 7), f64::NAN), vec![]);
        assert_eq!(s.ended(), None);
    }

    #[test]
    fn user_stop_sells_and_blocks_entry() {
        let mut s = entered(StrategyKind::OpenEntry);
        assert_eq!(s.user_stop(), vec![sell(100, Some(ExitReason::UserStop))]);
        assert_eq!(s.ended(), Some(ExitReason::UserStop));

        let mut flat = session(StrategyKind::OpenEntry, false);
        assert_eq!(flat.user_stop(), vec![]);
        assert_eq!(step(&mut flat, t(9, 5), 10_000.0), vec![]);
    }
}
