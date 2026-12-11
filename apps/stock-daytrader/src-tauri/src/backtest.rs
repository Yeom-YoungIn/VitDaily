//! 저장된 분봉으로 하루를 실제 엔진(DaySession)에 다시 돌린다. 주문은 다음 분봉 시가에 체결된다고 본다.

use chrono::NaiveDate;

use crate::broker::{Fill, Side};
use crate::config::{Instrument, RiskSettings, Times};
use crate::judgment::Regime;
use crate::risk::{DayTimes, ExitReason};
use crate::session::{Action, DayPlan, DaySession};
use crate::strategy::Bar;
use crate::vote::Decision;

pub struct DayInput<'a> {
    pub date: NaiveDate,
    pub regime: Regime,
    pub instrument: Instrument,
    pub bars: &'a [Bar],
    /// 판단 틀림 검사용 지수 분봉(대용 종목 가능)
    pub index: &'a [Bar],
    pub budget_krw: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DayResult {
    /// 수수료를 빼고 슬리피지를 반영한 실현 손익
    pub pnl: f64,
    pub fills: Vec<Fill>,
    pub exit: Option<ExitReason>,
}

pub fn simulate_day(input: &DayInput, risk: &RiskSettings, times: &Times, fee_rate: f64, slippage_pct: f64) -> anyhow::Result<DayResult> {
    let day_times = DayTimes::from(times)?;
    let plan = DayPlan {
        date: input.date,
        decision: Decision::Trade { regime: input.regime, share: 1.0, voters: vec![] },
        instrument: Some(input.instrument.clone()),
        budget_krw: input.budget_krw, fractional: false,
    };
    let mut session = DaySession::new(plan, risk.clone(), day_times.clone(), false);
    // runtime과 같은 규칙: 진입 시작 전에 본 첫 지수 봉일 때만 시가로 믿는다.
    let index_open = input.index.first().filter(|b| b.time < day_times.entry_start).map_or(0.0, |b| b.open);
    let (mut pending, mut fills, mut exit, mut fees) = (Vec::<Action>::new(), Vec::new(), None, 0.0);
    let mut fill_at = |session: &mut DaySession, actions: Vec<Action>, bar: &Bar, price: f64| {
        for a in actions {
            let (side, code, qty) = match a {
                Action::BuyAmount { .. } => unreachable!("백테스트는 정수 주문만 구성한다"),
                Action::Buy { code, qty } => (Side::Buy, code, qty.into()),
                Action::Sell { code, qty, reason } => {
                    exit = reason.or(exit);
                    (Side::Sell, code, qty)
                }
            };
            // 매수는 불리하게 비싸게, 매도는 싸게 체결된 것으로 본다.
            let price = price * if side == Side::Buy { 1.0 + slippage_pct / 100.0 } else { 1.0 - slippage_pct / 100.0 };
            let fill = Fill { side, code, qty, price, time: bar.time };
            fees += fee_rate * price * qty.shares();
            session.on_fill(&fill);
            fills.push(fill);
        }
    };
    for bar in input.bars {
        fill_at(&mut session, std::mem::take(&mut pending), bar, bar.open);
        let index_last = input.index.iter().take_while(|b| b.time <= bar.time).last().map_or(0.0, |b| b.close);
        pending = session.on_bar(bar, index_open, index_last);
    }
    if let Some(last) = input.bars.last() {
        fill_at(&mut session, pending, last, last.close);
    }
    Ok(DayResult { pnl: session.realized_pnl() - fees, fills, exit })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;
    use crate::strategy::StrategyKind;
    use chrono::NaiveTime;

    fn day(close: impl Fn(u32) -> f64) -> Vec<Bar> {
        (9 * 60..=15 * 60 + 30)
            .map(|m| {
                let c = close(m);
                Bar { time: NaiveTime::from_hms_opt(m / 60, m % 60, 0).unwrap(), open: c, high: c, low: c, close: c, volume: 1 }
            })
            .collect()
    }

    fn run(bars: &[Bar], slippage_pct: f64) -> DayResult {
        let s = Settings::default();
        let input = DayInput {
            date: NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(),
            regime: Regime::Up,
            instrument: Instrument { code: "122630".into(), name: String::new(), strategy: StrategyKind::OpenEntry },
            bars,
            index: bars,
            budget_krw: 1_000_000,
        };
        simulate_day(&input, &s.risk, &s.times, 0.001, slippage_pct).unwrap()
    }

    #[test]
    fn flat_day_buys_at_next_open_and_force_closes_paying_fees() {
        let r = run(&day(|_| 10_000.0), 0.0);
        let times: Vec<_> = r.fills.iter().map(|f| (f.side, f.time.format("%H:%M").to_string())).collect();
        assert_eq!(times, [(Side::Buy, "09:06".into()), (Side::Sell, "15:16".into())]);
        assert_eq!(r.exit, Some(ExitReason::ForceClose));
        assert!((r.pnl + 0.001 * 2.0 * 100.0 * 10_000.0).abs() < 1e-6, "{}", r.pnl);
    }

    #[test]
    fn drop_after_entry_stops_out_at_loss() {
        // 판단 틀림(10:00까지)·일일 한도(-2%)보다 손절(-1.5%)만 걸리게 10:30에 -1.6%
        let r = run(&day(|m| if m >= 10 * 60 + 30 { 9_840.0 } else { 10_000.0 }), 0.0);
        assert_eq!(r.exit, Some(ExitReason::PerTradeStop));
        assert_eq!(r.fills.len(), 2);
        assert!(r.pnl < -15_000.0, "{}", r.pnl);
    }

    #[test]
    fn slippage_lowers_pnl() {
        let bars = day(|m| if m >= 12 * 60 { 10_100.0 } else { 10_000.0 });
        let (base, slipped) = (run(&bars, 0.0), run(&bars, 0.1));
        let (buy, sell) = (&base.fills[0], &base.fills[1]);
        let expected = (buy.price + sell.price) * buy.qty.shares() * 0.001;
        assert!((base.pnl - slipped.pnl - expected).abs() < 1.0, "{} {}", base.pnl, slipped.pnl);
    }
}
