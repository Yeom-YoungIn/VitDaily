use crate::quantity::Quantity;
use chrono::{NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};

use crate::broker::{Fill, Side};
use crate::config::{Instrument, RiskSettings};
use crate::judgment::Regime;
use crate::risk::{evaluate, DayTimes, ExitReason, Holding, RiskInput, RiskVerdict};
use crate::strategy::{build_strategy, Bar, BarContext, Signal, Strategy, StrategyKind};
use crate::vote::Decision;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DayPlan {
    pub date: NaiveDate,
    pub decision: Decision,
    /// `Rest`이면 None
    pub instrument: Option<Instrument>,
    pub budget_krw: u64,
    /// 금액(소수점) 주문으로 사는 계획. 비트코인 ETF는 1주가 투입금보다 비쌀 때 켠다.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fractional: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Action {
    BuyAmount { code: String, budget: f64 },
    Buy { code: String, qty: u64 },
    Sell { code: String, qty: Quantity, reason: Option<ExitReason> },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum ReplanRefusal {
    DailyLossLimit,
    SameRegime,
}

/// 하루 상태 기계. I/O와 시계 없이 bar·fill만으로 움직인다(백테스트 재사용).
pub struct DaySession {
    plan: DayPlan,
    risk: RiskSettings,
    times: DayTimes,
    fractional: bool,
    exit_only: bool,
    /// Trade이고 종목이 있을 때만 Some
    strategy: Option<(Regime, Box<dyn Strategy>)>,
    /// 전날 이월 보유분. 당일 위험 판정·손익과 분리하고, 다 팔릴 때까지 진입하지 않는다.
    carry: Option<(String, Holding)>,
    carry_pnl: f64,
    /// 이월분이 야간 보유분이면 true. 매도 사유와 손익 기록을 가른다.
    carry_overnight: bool,
    holding: Option<(String, Holding)>,
    /// 수량 주문은 잔량, 금액 주문은 누적 체결량을 기록한다. 전량 체결되거나 실패해야 풀린다.
    pending: Option<(Action, Quantity)>,
    /// 매도를 결정했으면 보유가 0이 될 때까지 유지한다(실패·일부 체결 재시도).
    exiting: Option<Option<ExitReason>>,
    ended: Option<ExitReason>,
    entries: u32,
    /// 결과를 모르는 매수가 있으면 이중 진입을 막으려고 그날 신규 진입을 끊는다.
    entries_blocked: bool,
    afternoon_range_limit: Option<chrono::Duration>,
    afternoon_range_fill: Option<NaiveTime>,
    /// 마지막으로 매수를 낸 분봉 시각
    last_buy_at: Option<NaiveTime>,
    /// 외부 요인 매수 거절 뒤 다시 매수할 수 있는 분봉 시각
    buy_retry_at: Option<NaiveTime>,
    realized: f64,
    fills: Vec<Fill>,
    day_open: Option<f64>,
    /// 재계획 뒤(오후)에는 판단 틀림 감지를 끈다(`invalidation_rebase`면 끄지 않는다).
    invalidation_off: bool,
    /// 재계획 뒤 판단 틀림 기준 지수. `invalidation_rebase`일 때 재계획 뒤 첫 분봉의 지수 값으로 정한다.
    rebase_index: Option<f64>,
    replanned: bool,
    /// 판단 틀림 조건이 이어진 분봉 수
    wrong_bars: u32,
    /// 마지막으로 센 판단 틀림 지수 값. 밀린 분봉을 한 틱에 넣어도 같은 지수 값은 한 번만 센다.
    wrong_index: Option<f64>,
    /// 거래량 진입 조건을 통과했는지(조건이 없는 엔진은 늘 true)
    volume_ok: bool,
    /// OpenEntry 계획 보유분의 진입 이후 최고 종가. 보유가 없으면 None.
    peak: Option<f64>,
    /// 재계획으로 바뀌기 전 계획 종목들. 뒤늦게 온 매수 체결도 실제 보유라 받는다.
    replaced_codes: Vec<String>,
}

fn strategy_for(plan: &DayPlan) -> Option<(Regime, Box<dyn Strategy>)> {
    match (&plan.decision, &plan.instrument) {
        (Decision::Trade { regime, .. }, Some(i)) => Some((*regime, build_strategy(&i.strategy))),
        _ => None,
    }
}

impl DaySession {
    pub fn new(plan: DayPlan, risk: RiskSettings, times: DayTimes, exit_only: bool) -> Self {
        let strategy = strategy_for(&plan);
        Self {
            plan,
            risk,
            times,
            fractional: false,
            exit_only,
            strategy,
            carry: None,
            carry_pnl: 0.0,
            carry_overnight: false,
            holding: None,
            pending: None,
            exiting: None,
            ended: None,
            entries: 0,
            entries_blocked: false,
            afternoon_range_limit: None,
            afternoon_range_fill: None,
            last_buy_at: None,
            buy_retry_at: None,
            realized: 0.0,
            fills: Vec::new(),
            day_open: None,
            invalidation_off: false,
            rebase_index: None,
            replanned: false,
            wrong_bars: 0,
            wrong_index: None,
            volume_ok: true,
            peak: None,
            replaced_codes: Vec::new(),
        }
    }

    pub fn configure_orders(&mut self, fractional: bool, force_close: NaiveTime) {
        self.fractional = fractional;
        self.times.force_close = force_close;
    }

    pub(crate) fn limit_afternoon_range(&mut self, minutes: std::num::NonZeroU32) {
        if matches!(self.strategy, Some((Regime::Sideways, _)))
            && self.plan.instrument.as_ref().is_some_and(|i| matches!(i.strategy, StrategyKind::RangeRevert { .. }))
        {
            self.afternoon_range_limit = Some(chrono::Duration::minutes(minutes.get().into()));
        }
    }

    pub(crate) fn timed_exit(&mut self, now: NaiveTime) -> Vec<Action> {
        let (Some(start), Some(limit)) = (self.afternoon_range_fill, self.afternoon_range_limit) else {
            return vec![];
        };
        if self.pending.is_some() || self.holding.is_none() || self.carry.is_some()
            || self.ended.is_some() || now >= self.times.force_close || now - start < limit
        {
            return vec![];
        }
        self.sell(self.exiting.unwrap_or(Some(ExitReason::HoldingTimeout)))
    }

    pub fn on_bar(&mut self, bar: &Bar, index_open: f64, index_last: f64) -> Vec<Action> {
        self.on_bar_with_buy_limit(bar, index_open, index_last, None)
    }

    pub(crate) fn on_bar_with_buy_limit(&mut self, bar: &Bar, index_open: f64, index_last: f64, buy_limit: Option<u64>) -> Vec<Action> {
        if !(bar.close.is_finite() && bar.close > 0.0) {
            log::warn!("skip bar with invalid close {} at {}", bar.close, bar.time);
            return vec![];
        }
        let open = if bar.open.is_finite() && bar.open > 0.0 { bar.open } else { bar.close };
        let day_open = *self.day_open.get_or_insert(open);

        // Rest 날에는 판단 틀림을 볼 regime이 없으므로 index_open을 0으로 넘겨 그 검사만 건너뛴다.
        if self.replanned && self.rebase_index.is_none() && index_last > 0.0 {
            self.rebase_index = Some(index_last);
        }
        let (regime, index_open) = match &self.strategy {
            Some((r, _)) if self.invalidation_off => (*r, 0.0),
            Some((r, _)) if self.replanned => (*r, self.rebase_index.unwrap_or(0.0)),
            Some((r, _)) => (*r, index_open),
            None => (Regime::Sideways, 0.0),
        };
        // 재계획으로 갈아타는 중인 옛 보유분은 이 분봉(새 종목)으로 평가하지 않는다.
        let plan_code = self.plan.instrument.as_ref().map(|i| i.code.as_str());
        let holding = self.holding.as_ref().filter(|(c, _)| Some(c.as_str()) == plan_code).map(|(_, h)| h);
        // 횡보 전략은 시가 복귀 매도가 익절 역할이라 제외한다.
        let trailing = self.plan.instrument.as_ref().is_some_and(|i| !matches!(i.strategy, StrategyKind::RangeRevert { .. }));
        self.peak = holding.filter(|_| trailing).map(|_| self.peak.map_or(bar.close, |p| p.max(bar.close)));
        let input = |index_open| RiskInput {
            now: bar.time,
            regime,
            holding,
            last_price: bar.close,
            realized_pnl: self.realized,
            daily_budget: self.plan.budget_krw as f64,
            index_open,
            index_last,
            trailing_peak: self.peak,
        };
        let mut verdict = evaluate(&input(index_open), &self.risk, &self.times);
        if verdict == RiskVerdict::EndDay(ExitReason::Invalidated) {
            if self.wrong_index != Some(index_last) {
                (self.wrong_bars, self.wrong_index) = (self.wrong_bars + 1, Some(index_last));
            }
            if self.wrong_bars < self.risk.invalidation_confirm_bars {
                verdict = evaluate(&input(0.0), &self.risk, &self.times);
            }
        } else {
            (self.wrong_bars, self.wrong_index) = (0, None);
        }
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
                // 재계획 때 대기 중이던 옛 계획 매수가 뒤늦게 체결된 보유분
                RiskVerdict::Ok if holding.is_none() => Some(Some(ExitReason::Replan)),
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
        let budget = self.plan.budget_krw as f64 + self.realized.min(0.0);
        let qty = (budget / buy_limit.map_or(bar.close, |price| price as f64)).floor();
        if self.ended.is_some()
            || self.exit_only
            || self.entries_blocked
            || (self.afternoon_range_limit.is_some() && self.afternoon_range_fill.is_some())
            || !self.volume_ok
            || self.wrong_bars > 0
            || self.buy_retry_at.is_some_and(|at| bar.time < at)
            || self.entries >= self.risk.max_entries_per_day
            || budget <= 0.0 || (!self.fractional && qty < 1.0)
        {
            return vec![];
        }
        let (Some((regime, s)), Some(i)) = (&mut self.strategy, &self.plan.instrument) else {
            return vec![];
        };
        if *regime == Regime::Sideways && self.times.sideways_entry_until.is_some_and(|until| bar.time >= until) {
            return vec![];
        }
        if s.on_bar(bar, &ctx(false)) != Signal::Enter {
            return vec![];
        }
        self.entries += 1;
        self.last_buy_at = Some(bar.time);
        let code = i.code.clone();
        self.issue(if self.fractional { Action::BuyAmount { code, budget } } else { Action::Buy { code, qty: qty as u64 } })
    }

    fn issue(&mut self, a: Action) -> Vec<Action> {
        let qty = match &a {
            Action::BuyAmount { .. } => Quantity::default(),
            Action::Buy { qty, .. } => (*qty).into(),
            Action::Sell { qty, .. } => *qty,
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

    pub fn sell_carry(&mut self) -> Vec<Action> {
        let Some((code, h)) = &self.carry else { return vec![] };
        let reason = if self.carry_overnight { ExitReason::Overnight } else { ExitReason::Carryover };
        let a = Action::Sell { code: code.clone(), qty: h.qty, reason: Some(reason) };
        self.issue(a)
    }

    /// 대기 주문·보유 어디에도 맞지 않아 무시한 체결이면 false
    pub fn on_fill(&mut self, fill: &Fill) -> bool {
        let code = fill.code.as_str();
        let pending_match = matches!(&self.pending, Some((Action::Buy { code: c, .. } | Action::BuyAmount { code: c, .. }, _)) if fill.side == Side::Buy && c == code)
            || matches!(&self.pending, Some((Action::Sell { code: c, .. }, _)) if fill.side == Side::Sell && c == code);
        let applied = match fill.side {
            Side::Sell => {
                if let Some((_, h)) = self.carry.as_mut().filter(|(c, _)| c == code) {
                    let q = fill.qty.min(h.qty);
                    self.carry_pnl += (fill.price - h.entry_price) * q.shares();
                    h.qty -= q;
                    if h.qty == 0 {
                        self.carry = None;
                    }
                    true
                } else if let Some((_, h)) = self.holding.as_mut().filter(|(c, _)| c == code) {
                    let q = fill.qty.min(h.qty);
                    self.realized += (fill.price - h.entry_price) * q.shares();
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
                    h.entry_price = (h.entry_price * h.qty.shares() + fill.price * fill.qty.shares()) / (h.qty + fill.qty).shares();
                    h.qty += fill.qty;
                    true
                }
                // 실패 처리 뒤 늦게 온 계획 종목 매수도 실제 보유이므로 관리한다.
                None if pending_match
                    || self.plan.instrument.as_ref().is_some_and(|i| i.code == code)
                    || self.replaced_codes.iter().any(|c| c == code) =>
                {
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
        if fill.side == Side::Buy && pending_match && self.afternoon_range_limit.is_some()
            && self.last_buy_at.is_some_and(|t| t >= self.times.entry_start)
            && self.plan.instrument.as_ref().is_some_and(|i| i.code == fill.code)
        {
            // 엔진 틱과 같은 분 단위로 비교하고, 부분 체결은 첫 체결 시각을 유지한다.
            use chrono::Timelike;
            self.afternoon_range_fill.get_or_insert(NaiveTime::from_hms_opt(fill.time.hour(), fill.time.minute(), 0).unwrap());
        }
        self.fills.push(fill.clone());
        if pending_match {
            if let Some((Action::BuyAmount { .. }, filled)) = &mut self.pending {
                *filled += fill.qty;
            } else if let Some((_, left)) = &mut self.pending {
                *left = left.saturating_sub(fill.qty);
                if *left == 0 {
                    self.pending = None;
                }
            }
        }
        true
    }

    /// 잔액 부족·권한 없음처럼 곧바로 다시 내도 거절될 매수는 마지막 매수 분봉부터 설정한 분만큼 쉰다.
    pub fn pause_buys(&mut self) {
        let minutes = chrono::Duration::minutes(self.risk.buy_retry_cooldown_min.into());
        self.buy_retry_at = self.last_buy_at.map(|t| t + minutes);
    }

    pub(crate) fn last_buy_at(&self) -> Option<NaiveTime> {
        self.last_buy_at
    }

    pub(crate) fn cap_pending_buy(&mut self, action: &mut Action, limit: u64) {
        if let Action::Buy { qty, .. } = action {
            *qty = (*qty).min(limit);
            let remaining = (*qty).into();
            self.pending = Some((action.clone(), remaining));
        }
    }

    pub fn on_order_failed(&mut self, action: &Action) {
        if let Some((pending @ Action::Buy { qty, .. }, left)) = &self.pending {
            if pending == action && *left == *qty && self.holding.is_none() {
                if let Some((_, strategy)) = &mut self.strategy {
                    strategy.rejected_entry();
                }
            }
        }
        self.finish_pending(action);
    }

    pub(crate) fn finish_pending(&mut self, action: &Action) {
        // 일부라도 체결된 매수는 진입으로 센다.
        let untouched = matches!(&self.pending, Some((Action::Buy { qty, .. }, left)) if *left == *qty)
            || matches!(&self.pending, Some((Action::BuyAmount { .. }, filled)) if *filled == 0);
        self.pending = None;
        if matches!(action, Action::Buy { .. } | Action::BuyAmount { .. }) && untouched {
            self.entries = self.entries.saturating_sub(1);
        }
    }

    pub fn user_stop(&mut self) -> Vec<Action> {
        self.end_day(ExitReason::UserStop)
    }

    pub fn end_day(&mut self, reason: ExitReason) -> Vec<Action> {
        self.ended.get_or_insert(reason);
        if self.pending.is_some() {
            return vec![];
        }
        if self.carry.is_some() {
            return self.sell_carry();
        }
        self.sell(Some(reason))
    }

    /// 장중 재계획. 실현 손익·진입 횟수·체결·이월·진입 차단은 유지한다.
    pub fn replan(&mut self, plan: DayPlan, now: NaiveTime) -> Result<Vec<Action>, ReplanRefusal> {
        if self.ended == Some(ExitReason::DailyLossLimit) {
            return Err(ReplanRefusal::DailyLossLimit);
        }
        let same_regime = matches!(
            (&self.plan.decision, &plan.decision),
            (Decision::Trade { regime: a, .. }, Decision::Trade { regime: b, .. }) if a == b
        );
        if same_regime && self.ended.is_none() {
            return Err(ReplanRefusal::SameRegime);
        }
        self.afternoon_range_limit = None;
        self.strategy = strategy_for(&plan);
        if let Some(i) = self.plan.instrument.take() {
            self.replaced_codes.push(i.code);
        }
        self.plan = plan;
        self.ended = None;
        self.buy_retry_at = None; // 거절은 이전 종목 사유라 새 종목 진입을 막지 않는다
        self.invalidation_off = !self.risk.invalidation_rebase;
        (self.replanned, self.rebase_index, self.wrong_bars, self.wrong_index) = (true, None, 0, None);
        self.times.entry_start = now;
        self.day_open = None;
        let new_code = self.plan.instrument.as_ref().map(|i| i.code.as_str());
        if self.holding.as_ref().is_none_or(|(c, _)| Some(c.as_str()) == new_code) {
            return Ok(vec![]);
        }
        self.exiting = Some(Some(ExitReason::Replan));
        // 대기 주문·이월분이 있으면 다음 분봉에서 exiting으로 매도한다.
        if self.pending.is_some() || self.carry.is_some() {
            return Ok(vec![]);
        }
        Ok(self.sell(Some(ExitReason::Replan)))
    }

    pub fn adopt_holding(&mut self, code: &str, h: Holding) {
        self.carry = Some((code.to_string(), h));
    }

    /// 이월분이 전날 장 마감에 산 야간 보유분이다.
    pub fn mark_overnight(&mut self) {
        self.carry_overnight = true;
    }

    pub fn is_overnight(&self) -> bool {
        self.carry_overnight
    }

    /// 판단 틀림 검사 기준 지수. 재계획 뒤 재기준이면 그 값, 아니면 `index_open`이다.
    pub fn invalidation_base(&self, index_open: f64) -> f64 {
        if self.replanned { self.rebase_index.unwrap_or(0.0) } else { index_open }
    }

    /// 거래량 진입 조건 결과. false면 신규 진입만 멈춘다.
    pub fn set_volume_ok(&mut self, ok: bool) {
        self.volume_ok = ok;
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

    /// OpenEntry 계획 보유분의 진입 이후 최고 종가(트레일링 스톱 기준)
    pub fn trailing_peak(&self) -> Option<f64> {
        self.peak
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

    pub fn entries(&self) -> u32 {
        self.entries
    }

    /// 결과 불명 매수 등으로 오늘 신규 진입을 끊었는지. 재계획해도 유지된다.
    pub fn entries_blocked(&self) -> bool {
        self.entries_blocked
    }

    /// 현재 전략 인스턴스의 기준가(첫 분봉 시가). 재계획하면 다시 정한다.
    pub fn day_open(&self) -> Option<f64> {
        self.day_open
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;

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
            instrument: Some(Instrument { code: CODE.into(), name: String::new(), strategy }),
            budget_krw: 1_000_000, fractional: false,
        };
        DaySession::new(plan, s.risk, DayTimes::from(&s.times).unwrap(), exit_only)
    }

    fn step(s: &mut DaySession, time: NaiveTime, close: f64) -> Vec<Action> {
        s.on_bar(&bar(time, close), 1000.0, 1000.0)
    }

    fn fill(side: Side, qty: u64, price: f64, time: NaiveTime) -> Fill {
        Fill { side, code: CODE.into(), qty: qty.into(), price, time }
    }

    fn sell(qty: u64, reason: Option<ExitReason>) -> Action {
        Action::Sell { code: CODE.into(), qty: qty.into(), reason }
    }

    fn entered(strategy: StrategyKind) -> DaySession {
        let mut s = session(strategy, false);
        assert_eq!(step(&mut s, t(9, 5), 10_000.0), vec![Action::Buy { code: CODE.into(), qty: 100 }]);
        s.on_fill(&fill(Side::Buy, 100, 10_000.0, t(9, 5)));
        s
    }

    #[test]
    fn open_entry_sells_on_trailing_stop() {
        let mut s = entered(StrategyKind::OpenEntry);
        assert_eq!(step(&mut s, t(9, 6), 10_300.0), vec![]);
        assert_eq!(s.trailing_peak(), Some(10_300.0));
        assert_eq!(step(&mut s, t(9, 7), 10_190.0), vec![sell(100, Some(ExitReason::TrailingStop))]);
    }

    #[test]
    fn breakout_entry_also_uses_trailing_stop() {
        let mut s = session(StrategyKind::OpeningRangeBreakout { minutes: 1 }, false);
        assert_eq!(step(&mut s, t(9, 5), 10_000.0), vec![]);
        assert_eq!(step(&mut s, t(9, 6), 10_010.0), vec![Action::Buy { code: CODE.into(), qty: 99 }]);
        s.on_fill(&fill(Side::Buy, 99, 10_000.0, t(9, 6)));
        step(&mut s, t(9, 7), 10_300.0);
        assert_eq!(step(&mut s, t(9, 8), 10_190.0), vec![sell(99, Some(ExitReason::TrailingStop))]);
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
        assert!(matches!(a.as_slice(), [Action::Sell { qty, .. }] if *qty == 100), "{a:?}");
        s.on_fill(&fill(Side::Sell, 100, 9_700.0, t(9, 6)));
        assert_eq!(s.realized_pnl(), -30_000.0);

        assert_eq!(step(&mut s, t(9, 7), 9_700.0), vec![]);
        assert_eq!(s.ended(), Some(ExitReason::DailyLossLimit));
        assert_eq!(step(&mut s, t(9, 8), 9_700.0), vec![]);
        assert_eq!(s.fills().len(), 2);
    }

    #[test]
    fn rejected_breakout_rechecks_high_after_cooldown() {
        let mut s = session(StrategyKind::OpeningRangeBreakout { minutes: 1 }, false);
        step(&mut s, t(9, 5), 10_000.0);
        let a = step(&mut s, t(9, 6), 10_010.0);
        s.on_order_failed(&a[0]);
        s.pause_buys();
        assert!(step(&mut s, t(9, 10), 10_010.0).is_empty());
        assert!(step(&mut s, t(9, 11), 9_990.0).is_empty());
        assert_eq!(step(&mut s, t(9, 12), 10_020.0).len(), 1);
    }

    #[test]
    fn rejected_buy_waits_cooldown_before_retrying() {
        let mut s = session(StrategyKind::RangeRevert { band_pct: 0.3 }, false);
        let first = Bar { open: 10_100.0, ..bar(t(9, 5), 10_000.0) };
        let a = s.on_bar(&first, 1000.0, 1000.0);
        assert_eq!(a, vec![Action::Buy { code: CODE.into(), qty: 100 }]);
        s.on_order_failed(&a[0]);
        s.pause_buys();
        for m in 6..10 {
            assert_eq!(step(&mut s, t(9, m), 10_000.0), vec![], "09:{m:02}은 거절 후 5분 안이다");
        }
        assert_eq!(step(&mut s, t(9, 10), 10_000.0), vec![Action::Buy { code: CODE.into(), qty: 100 }]);
    }

    #[test]
    fn replan_clears_buy_pause() {
        let mut s = session(StrategyKind::RangeRevert { band_pct: 0.3 }, false);
        let first = Bar { open: 10_100.0, ..bar(t(9, 5), 10_000.0) };
        let a = s.on_bar(&first, 1000.0, 1000.0);
        s.on_order_failed(&a[0]);
        s.pause_buys();
        let mut plan = s.plan().clone();
        plan.decision = Decision::Trade { regime: Regime::Sideways, share: 1.0, voters: vec![] };
        plan.instrument = Some(Instrument { code: "069500".into(), name: String::new(), strategy: StrategyKind::OpenEntry });
        s.replan(plan, t(9, 6)).unwrap();
        assert!(matches!(step(&mut s, t(9, 6), 10_000.0).as_slice(), [Action::Buy { .. }]), "새 종목은 이전 종목의 거절로 쉬지 않는다");
    }

    #[test]
    fn temporary_buy_failure_retries_next_bar() {
        let mut s = session(StrategyKind::RangeRevert { band_pct: 0.3 }, false);
        let first = Bar { open: 10_100.0, ..bar(t(9, 5), 10_000.0) };
        let a = s.on_bar(&first, 1000.0, 1000.0);
        s.on_order_failed(&a[0]);
        assert_eq!(step(&mut s, t(9, 6), 10_000.0), vec![Action::Buy { code: CODE.into(), qty: 100 }], "쉬라는 지시가 없으면 바로 다시 산다");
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
        s.adopt_holding(CODE, Holding { entry_price: 10_000.0, qty: 50.into() });
        assert_eq!(step(&mut s, t(9, 6), 10_000.0), vec![sell(50, Some(ExitReason::Carryover))]);
    }

    #[test]
    fn carryover_is_sold_first_and_kept_out_of_today() {
        let s0 = Settings::default();
        let plan = DayPlan {
            date: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            decision: Decision::Trade { regime: Regime::Down, share: 1.0, voters: vec!["a".into()] },
            instrument: Some(Instrument { code: "252670".into(), name: String::new(), strategy: StrategyKind::OpenEntry }),
            budget_krw: 1_000_000, fractional: false,
        };
        let mut s = DaySession::new(plan, s0.risk, DayTimes::from(&s0.times).unwrap(), false);
        s.adopt_holding(CODE, Holding { entry_price: 10_000.0, qty: 50.into() });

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

    fn plan(regime: Regime, code: &str, strategy: StrategyKind) -> DayPlan {
        DayPlan {
            date: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            decision: Decision::Trade { regime, share: 1.0, voters: vec!["a".into()] },
            instrument: Some(Instrument { code: code.into(), name: String::new(), strategy }),
            budget_krw: 1_000_000, fractional: false,
        }
    }

    fn session_with(p: DayPlan) -> DaySession {
        let s = Settings::default();
        DaySession::new(p, s.risk, DayTimes::from(&s.times).unwrap(), false)
    }

    #[test]
    fn sideways_does_not_buy_from_entry_cutoff() {
        let mut s = session_with(plan(Regime::Sideways, "069500", StrategyKind::OpenEntry));
        assert_eq!(step(&mut s, t(14, 0), 10_000.0), vec![]);
    }

    #[test]
    fn up_still_buys_after_sideways_cutoff() {
        let mut s = session_with(plan(Regime::Up, CODE, StrategyKind::OpenEntry));
        assert_eq!(step(&mut s, t(14, 0), 10_000.0), vec![Action::Buy { code: CODE.into(), qty: 100 }]);
    }

    #[test]
    fn replan_switches_after_selling_old_holding() {
        let mut s = session_with(plan(Regime::Sideways, "069500", StrategyKind::OpenEntry));
        assert_eq!(step(&mut s, t(9, 5), 10_000.0), vec![Action::Buy { code: "069500".into(), qty: 100 }]);
        s.on_fill(&Fill { code: "069500".into(), ..fill(Side::Buy, 100, 10_000.0, t(9, 5)) });

        let a = s.replan(plan(Regime::Down, "252670", StrategyKind::OpenEntry), t(13, 0));
        assert_eq!(a, Ok(vec![Action::Sell { code: "069500".into(), qty: 100.into(), reason: Some(ExitReason::Replan) }]));
        // 분봉은 새 종목(252670)의 것이라 옛 보유분 손절·손익 판정에 쓰면 안 된다.
        assert_eq!(step(&mut s, t(13, 0), 5_000.0), vec![], "매도 체결 전에는 진입하지 않는다");
        s.on_fill(&Fill { code: "069500".into(), ..fill(Side::Sell, 100, 10_000.0, t(13, 0)) });
        assert_eq!(step(&mut s, t(13, 1), 5_000.0), vec![Action::Buy { code: "252670".into(), qty: 200 }]);
    }

    #[test]
    fn replan_sell_blocked_by_pending_is_issued_next_bar() {
        let mut s = session(StrategyKind::RangeRevert { band_pct: 0.3 }, false);
        step(&mut s, t(9, 4), 10_000.0);
        assert_eq!(step(&mut s, t(9, 5), 9_970.0), vec![Action::Buy { code: CODE.into(), qty: 100 }]);
        s.on_fill(&fill(Side::Buy, 100, 9_970.0, t(9, 5)));
        assert_eq!(step(&mut s, t(9, 6), 10_000.0), vec![sell(100, None)]);
        assert_eq!(s.replan(plan(Regime::Down, "252670", StrategyKind::OpenEntry), t(9, 6)), Ok(vec![]));
        s.on_order_failed(&sell(100, None));
        assert_eq!(step(&mut s, t(9, 7), 10_000.0), vec![sell(100, Some(ExitReason::Replan))]);
    }

    #[test]
    fn replan_refused_after_daily_loss_limit() {
        let mut s = session(StrategyKind::OpenEntry, false);
        step(&mut s, t(9, 5), 10_000.0);
        s.on_fill(&fill(Side::Buy, 100, 10_000.0, t(9, 5)));
        assert!(matches!(step(&mut s, t(9, 6), 9_700.0).as_slice(), [Action::Sell { qty, .. }] if *qty == 100));
        s.on_fill(&fill(Side::Sell, 100, 9_700.0, t(9, 6)));
        step(&mut s, t(9, 7), 9_700.0);
        assert_eq!(s.ended(), Some(ExitReason::DailyLossLimit));

        let before = s.plan().clone();
        let p = plan(Regime::Down, "252670", StrategyKind::OpenEntry);
        assert_eq!(s.replan(p, t(13, 0)), Err(ReplanRefusal::DailyLossLimit));
        assert_eq!(s.plan(), &before);
        assert_eq!(s.ended(), Some(ExitReason::DailyLossLimit));
        assert_eq!(step(&mut s, t(13, 1), 9_700.0), vec![]);
    }

    #[test]
    fn replan_same_regime_keeps_strategy() {
        let mut s = entered(StrategyKind::OpenEntry);
        let before = s.plan().clone();
        let p = plan(Regime::Up, "252670", StrategyKind::OpenEntry);
        assert_eq!(s.replan(p, t(13, 0)), Err(ReplanRefusal::SameRegime));
        assert_eq!(s.plan(), &before);
        assert_eq!(step(&mut s, t(13, 1), 10_000.0), vec![], "보유분을 팔지 않는다");
        s.on_fill(&fill(Side::Sell, 100, 10_000.0, t(13, 2)));
        assert_eq!(step(&mut s, t(13, 3), 10_000.0), vec![], "OpenEntry가 다시 진입하지 않는다");
    }

    #[test]
    fn replan_resumes_invalidated_day_with_new_base() {
        let mut s = session(StrategyKind::RangeRevert { band_pct: 0.3 }, false);
        let first = Bar { open: 10_300.0, ..bar(t(9, 5), 10_300.0) };
        assert_eq!(s.on_bar(&first, 1000.0, 993.0), vec![]);
        assert_eq!(s.ended(), Some(ExitReason::Invalidated));

        let p = plan(Regime::Down, CODE, StrategyKind::RangeRevert { band_pct: 0.3 });
        assert_eq!(s.replan(p, t(9, 30)), Ok(vec![]));
        assert_eq!(s.ended(), None);
        // 지수가 Down 판단과 반대로 1% 올라도 오후에는 판단 틀림으로 끝내지 않는다.
        assert_eq!(s.on_bar(&bar(t(9, 31), 10_000.0), 1000.0, 1010.0), vec![], "옛 기준가 10,300이면 여기서 산다");
        assert_eq!(s.on_bar(&bar(t(9, 32), 9_970.0), 1000.0, 1010.0), vec![Action::Buy { code: CODE.into(), qty: 100 }]);
        assert_eq!(s.ended(), None);
    }

    /// 비트코인 엔진 위험 설정(판단 틀림 1% · 3봉 확인 · 재계획 뒤 재기준)과 종일 검사 시각
    fn btc_session() -> DaySession {
        let b = Settings::default().btc;
        let plan = DayPlan {
            date: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            decision: Decision::Trade { regime: Regime::Up, share: 1.0, voters: vec!["a".into()] },
            instrument: Some(Instrument { code: CODE.into(), name: String::new(), strategy: StrategyKind::OpenEntry }),
            budget_krw: 1_000_000, fractional: false,
        };
        DaySession::new(plan, b.engines.live.risk, DayTimes::from(&b.times).unwrap(), false)
    }

    #[test]
    fn low_volume_holds_entry_until_volume_returns() {
        let mut s = btc_session();
        s.set_volume_ok(false);
        assert_eq!(s.on_bar(&bar(t(9, 5), 10_000.0), 1000.0, 1000.0), vec![], "거래량이 적으면 진입하지 않는다");
        s.set_volume_ok(true);
        assert_eq!(s.on_bar(&bar(t(9, 6), 10_000.0), 1000.0, 1000.0), vec![Action::Buy { code: CODE.into(), qty: 100 }]);
        s.on_fill(&fill(Side::Buy, 100, 10_000.0, t(9, 6)));
        s.set_volume_ok(false);
        assert_eq!(s.on_bar(&bar(t(15, 15), 10_000.0), 1000.0, 1000.0), vec![sell(100, Some(ExitReason::ForceClose))], "정리는 거래량과 무관하다");
    }

    #[test]
    fn invalidation_needs_consecutive_confirming_bars() {
        let mut s = btc_session();
        assert_eq!(s.on_bar(&bar(t(9, 5), 10_000.0), 1000.0, 1000.0), vec![Action::Buy { code: CODE.into(), qty: 100 }]);
        s.on_fill(&fill(Side::Buy, 100, 10_000.0, t(9, 5)));
        assert_eq!(s.on_bar(&bar(t(13, 0), 10_000.0), 1000.0, 989.0), vec![], "1봉째는 지켜본다");
        assert_eq!(s.on_bar(&bar(t(13, 1), 10_000.0), 1000.0, 995.0), vec![], "기준 안으로 돌아오면 다시 센다");
        assert_eq!(s.on_bar(&bar(t(13, 2), 10_000.0), 1000.0, 989.0), vec![]);
        assert_eq!(s.on_bar(&bar(t(13, 3), 10_000.0), 1000.0, 988.0), vec![]);
        assert_eq!(s.on_bar(&bar(t(13, 4), 10_000.0), 1000.0, 987.0), vec![sell(100, Some(ExitReason::Invalidated))], "오후에도 3봉 연속이면 정리");
        assert_eq!(s.ended(), Some(ExitReason::Invalidated));
    }

    #[test]
    fn no_entry_while_invalidation_is_being_confirmed() {
        let mut s = btc_session();
        assert_eq!(s.on_bar(&bar(t(9, 5), 10_000.0), 1000.0, 989.0), vec![], "판단 틀림을 확인하는 동안에는 사지 않는다");
        assert_eq!(s.on_bar(&bar(t(9, 6), 10_000.0), 1000.0, 1000.0), vec![Action::Buy { code: CODE.into(), qty: 100 }], "기준 안으로 돌아오면 산다");
    }

    #[test]
    fn same_index_reading_counts_once_toward_confirmation() {
        let mut s = btc_session();
        for m in 1..4 {
            s.on_bar(&bar(t(9, m), 10_000.0), 1000.0, 989.0);
        }
        assert_eq!(s.ended(), None, "밀린 분봉 셋을 한 지수 값으로 넣으면 한 번만 센다");
        s.on_bar(&bar(t(9, 4), 10_000.0), 1000.0, 988.0);
        s.on_bar(&bar(t(9, 5), 10_000.0), 1000.0, 987.0);
        assert_eq!(s.ended(), Some(ExitReason::Invalidated));
        assert_eq!(s.invalidation_base(1000.0), 1000.0);
    }

    #[test]
    fn rebased_invalidation_after_replan_uses_replan_index() {
        let mut s = btc_session();
        for m in 1..4 {
            assert_eq!(s.on_bar(&bar(t(9, m), 10_000.0), 1000.0, 990.0 - m as f64), vec![], "진입 시작(09:05) 전");
        }
        assert_eq!(s.ended(), Some(ExitReason::Invalidated));
        assert_eq!(s.replan(plan(Regime::Up, CODE, StrategyKind::OpenEntry), t(12, 50)), Ok(vec![]));
        // 재계획 시점 지수 980이 새 기준이다. 시가(1000) 대비로는 -2%지만 새 기준 대비 -0.5%라 계속 거래한다.
        assert_eq!(s.on_bar(&bar(t(12, 51), 10_000.0), 1000.0, 980.0), vec![Action::Buy { code: CODE.into(), qty: 100 }]);
        s.on_fill(&fill(Side::Buy, 100, 10_000.0, t(12, 51)));
        for m in 52..54 {
            assert_eq!(s.on_bar(&bar(t(12, m), 10_000.0), 1000.0, 975.0 + m as f64 / 100.0), vec![]);
        }
        assert_eq!(s.ended(), None);
        for m in 54..57 {
            s.on_bar(&bar(t(12, m), 10_000.0), 1000.0, 970.0 - m as f64 / 100.0);
        }
        assert_eq!(s.ended(), Some(ExitReason::Invalidated), "새 기준 대비 -1%가 3봉 이어지면 정리");
    }

    #[test]
    fn late_buy_of_old_plan_after_replan_is_sold() {
        let mut s = session(StrategyKind::OpenEntry, false);
        assert_eq!(step(&mut s, t(9, 5), 10_000.0), vec![Action::Buy { code: CODE.into(), qty: 100 }]);
        assert_eq!(s.replan(plan(Regime::Down, "252670", StrategyKind::OpenEntry), t(9, 6)), Ok(vec![]));
        s.on_fill(&fill(Side::Buy, 100, 10_000.0, t(9, 6)));
        assert_eq!(step(&mut s, t(9, 7), 5_000.0), vec![sell(100, Some(ExitReason::Replan))]);
    }

    #[test]
    fn late_buy_of_old_plan_after_failure_and_replan_is_sold() {
        let mut s = session(StrategyKind::OpenEntry, false);
        let a = step(&mut s, t(9, 5), 10_000.0);
        assert_eq!(s.replan(plan(Regime::Down, "252670", StrategyKind::OpenEntry), t(9, 6)), Ok(vec![]));
        s.on_order_failed(&a[0]);
        assert!(s.on_fill(&fill(Side::Buy, 100, 10_000.0, t(9, 7))), "실제 보유이므로 버리지 않는다");
        assert_eq!(step(&mut s, t(9, 8), 5_000.0), vec![sell(100, Some(ExitReason::Replan))]);
    }

    #[test]
    fn replan_keeps_entries_blocked() {
        let mut s = session(StrategyKind::OpenEntry, false);
        s.block_entries();
        assert_eq!(s.replan(plan(Regime::Down, "252670", StrategyKind::OpenEntry), t(13, 0)), Ok(vec![]));
        assert_eq!(step(&mut s, t(13, 1), 5_000.0), vec![]);
    }

    #[test]
    fn replan_keeps_entry_count() {
        let mut s = session(StrategyKind::RangeRevert { band_pct: 0.3 }, false);
        s.on_bar(&Bar { open: 10_000.0, ..bar(t(9, 4), 10_000.0) }, 1000.0, 1000.0);
        for m in [5, 7, 9] {
            assert_eq!(step(&mut s, t(9, m), 9_970.0), vec![Action::Buy { code: CODE.into(), qty: 100 }]);
            s.on_fill(&fill(Side::Buy, 100, 9_970.0, t(9, m)));
            if m < 9 {
                assert_eq!(step(&mut s, t(9, m + 1), 10_000.0), vec![sell(100, None)]);
                s.on_fill(&fill(Side::Sell, 100, 10_000.0, t(9, m + 1)));
            }
        }

        let p = plan(Regime::Down, "252670", StrategyKind::OpenEntry);
        assert_eq!(s.replan(p, t(13, 0)), Ok(vec![sell(100, Some(ExitReason::Replan))]));
        s.on_fill(&fill(Side::Sell, 100, 10_000.0, t(13, 0)));
        assert_eq!(step(&mut s, t(13, 1), 10_000.0), vec![], "진입 3회는 재계획으로 초기화되지 않는다");
    }
}
