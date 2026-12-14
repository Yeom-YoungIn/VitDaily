//! 네 조합(앙상블·Opus 단독 × 상승 2배·1배)을 한 계좌처럼 하루 돌린다. 주문은 다음 분봉 시가, 강제 정리는 그 분봉 시가에 체결된다고 본다.
use std::collections::{BTreeMap, BTreeSet};

use chrono::{Duration, NaiveTime};

use crate::broker::{Fill, Side};
use crate::clock::parse_hm;
use crate::config::{Market, Settings, TradingMode};
use crate::journal::{DayRecord, MiddayOutcome};
use crate::judgment::{Judgment, JudgmentStatus, Regime};
use crate::risk::{DayTimes, ExitReason};
use crate::runtime::plan_for;
use crate::session::{Action, DayPlan, DaySession};
use crate::strategy::Bar;
use crate::vote::{decide, rest_ko, Decision, RestReason};

use super::{Outcome, UP_CODES};

/// 단독 비교 모델. 효과 수준이 다른 Opus는 다른 모델로 본다.
const SOLO_MODEL: &str = "claude opus 5 5 high";

fn solo<'a>(judgments: &'a [Judgment], when: &str) -> Result<&'a Judgment, String> {
    let key = |id: &str| id.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    judgments
        .iter()
        .filter(|j| j.status == JudgmentStatus::Ok && j.regime.is_some() && key(&j.model_id) == SOLO_MODEL)
        .max_by_key(|j| j.written_at)
        .ok_or_else(|| format!("{when} Opus 5.5 High 판단 없음"))
}

pub(super) fn simulate(
    record: &DayRecord,
    bars: &BTreeMap<String, Vec<Bar>>,
    index: &[Bar],
    settings: &Settings,
) -> Result<[Outcome; 4], String> {
    if record.plan.budget_krw == 0 {
        return Err("하루 투입금 없음".into());
    }
    let ensemble = match &record.plan.decision {
        Decision::Rest { reason: r @ (RestReason::Halted | RestReason::StoppedByUser | RestReason::NotTradingDay | RestReason::StartedLate
            | RestReason::NoBudget | RestReason::DataError | RestReason::BudgetBelowOneShare) } => return Err(format!("오전 계획 없음: {}", rest_ko(r))),
        d => d.clone(),
    };
    let vote = |j: &Judgment| decide(std::slice::from_ref(j), &[], &settings.vote, settings.rest_on_weak_evidence());
    let opus = vote(solo(&record.judgments, "오전")?);
    // 정오를 건너뛴 날(관측 실패·엔진 꺼짐)은 네 조합 모두 오전 계획을 유지한다.
    let midday_ran = record.midday_outcome.as_ref().is_some_and(|o| !matches!(o, MiddayOutcome::Skipped { .. }));
    let ensemble_midday = match &record.midday_outcome {
        Some(MiddayOutcome::Applied { decision, .. }) => Some(decision.clone()),
        _ => None,
    };
    let opus_midday = if midday_ran { Some(vote(solo(&record.midday_judgments, "정오")?)) } else { None };

    let times = DayTimes::from(&settings.times).map_err(|e| format!("{e:#}"))?;
    let minutes: Vec<NaiveTime> = std::iter::successors(Some(Market::Kr.open()), |t| (*t < times.force_close).then(|| *t + Duration::minutes(1))).collect();
    let codes: BTreeSet<&str> = UP_CODES.into_iter().chain([settings.mapping.down.code.as_str(), settings.mapping.sideways.code.as_str()]).collect();
    let mut by_code = BTreeMap::new();
    for code in codes {
        let have: BTreeMap<NaiveTime, &Bar> = bars.get(code).into_iter().flatten().map(|b| (b.time, b)).collect();
        if let Some(t) = minutes.iter().find(|t| !have.get(t).is_some_and(|b| b.open > 0.0 && b.close > 0.0)) {
            return Err(format!("{code} 분봉 누락 {}", t.format("%H:%M")));
        }
        by_code.insert(code, have);
    }
    let day = Day { record, settings, times, midday: parse_hm(&settings.times.midday_plan).map_err(|e| format!("{e:#}"))?, minutes, bars: by_code, index };
    let [lev, one] = UP_CODES;
    Ok([
        day.run(&ensemble, ensemble_midday.as_ref(), lev),
        day.run(&ensemble, ensemble_midday.as_ref(), one),
        day.run(&opus, opus_midday.as_ref(), lev),
        day.run(&opus, opus_midday.as_ref(), one),
    ])
}

struct Day<'a> {
    record: &'a DayRecord,
    settings: &'a Settings,
    times: DayTimes,
    midday: NaiveTime,
    minutes: Vec<NaiveTime>,
    bars: BTreeMap<&'a str, BTreeMap<NaiveTime, &'a Bar>>,
    index: &'a [Bar],
}

#[derive(Default)]
struct Book {
    outcome: Outcome,
    fees: f64,
    open_fees: f64,
}

impl Day<'_> {
    /// 오전 판단대로 시작해 정오 판단으로 갈아탄다. runtime의 틱 순서(보유 시간 만료 → 분봉 → 정오 재계획)를 따른다.
    fn run(&self, morning: &Decision, midday: Option<&Decision>, up: &str) -> Outcome {
        let mut session = DaySession::new(self.plan(morning, up), self.settings.risk.clone(), self.times.clone(), false);
        let index_open = self.index.first().filter(|b| b.time < self.times.entry_start).map_or(0.0, |b| b.open);
        let (mut book, mut pending) = (Book::default(), Vec::new());
        for &t in &self.minutes {
            self.fill(&mut session, &mut book, std::mem::take(&mut pending), t);
            if t >= self.times.force_close {
                let actions = session.end_day(ExitReason::ForceClose);
                self.fill(&mut session, &mut book, actions, t);
                break;
            }
            pending = session.timed_exit(t);
            if pending.is_empty() {
                let feed = session.plan().instrument.as_ref().map(|i| i.code.clone()).or_else(|| session.holding().map(|(c, _)| c.to_string()));
                if let Some(code) = feed {
                    let index_last = self.index.iter().take_while(|b| b.time <= t).last().map_or(0.0, |b| b.close);
                    pending = session.on_bar(self.bars[code.as_str()][&t], index_open, index_last);
                }
            }
            if let Some(decision) = midday.filter(|_| t == self.midday) {
                pending.extend(self.replan(&mut session, decision, up, t));
            }
        }
        book.outcome.pnl = session.realized_pnl() - book.fees;
        book.outcome
    }

    fn plan(&self, decision: &Decision, up: &str) -> DayPlan {
        let mut plan = plan_for(self.settings, self.record.date, decision.clone());
        plan.budget_krw = self.record.plan.budget_krw;
        if matches!(plan.decision, Decision::Trade { regime: Regime::Up, .. }) {
            if let Some(i) = &mut plan.instrument {
                i.code = up.into();
            }
        }
        plan
    }

    /// runtime::midday_decide·apply_replan과 같은 규칙
    fn replan(&self, session: &mut DaySession, decision: &Decision, up: &str, now: NaiveTime) -> Vec<Action> {
        if session.plan().decision.rested_instrument().is_some() {
            return vec![];
        }
        let plan = self.plan(decision, up);
        let rest_switch = matches!(plan.decision, Decision::Rest { reason: RestReason::RegimeRest { .. } }) && matches!(session.plan().decision, Decision::Trade { .. });
        if matches!(plan.decision, Decision::Rest { .. }) && !rest_switch {
            return vec![];
        }
        let Ok(actions) = session.replan(plan, now) else { return vec![] };
        if self.settings.mode == TradingMode::Live {
            session.limit_afternoon_range(self.settings.kr_afternoon_hold_minutes);
        }
        actions
    }

    fn fill(&self, session: &mut DaySession, book: &mut Book, actions: Vec<Action>, t: NaiveTime) {
        let slip = self.settings.backtest_slippage_pct / 100.0;
        for a in actions {
            let (side, code, qty) = match a {
                Action::BuyAmount { .. } => unreachable!("국장 비교는 정수 주문만 낸다"),
                Action::Buy { code, qty } => (Side::Buy, code, qty.into()),
                Action::Sell { code, qty, .. } => (Side::Sell, code, qty),
            };
            let price = self.bars[code.as_str()][&t].open * if side == Side::Buy { 1.0 + slip } else { 1.0 - slip };
            let fee = self.settings.fee_rate * price * qty.shares();
            let before = session.realized_pnl();
            session.on_fill(&Fill { side, code, qty, price, time: t });
            book.fees += fee;
            book.open_fees += fee;
            if side == Side::Sell {
                let pnl = session.realized_pnl() - before - book.open_fees;
                book.outcome.trades += 1;
                book.outcome.wins += u32::from(pnl > 0.0);
                book.open_fees = 0.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::parse_hm;
    use crate::config::TradingMode;
    use crate::strategy::StrategyKind;
    use chrono::{Duration, NaiveTime};
    use serde_json::{Value, json};

    fn judgment(model: &str, regime: &str, at: &str) -> Value {
        json!({
            "date":"2026-12-14", "schema_version":1, "model_id":model, "status":"ok",
            "regime":regime, "evidence_grade":3, "reasons":[], "indicators":{},
            "events_today":[], "sources":[], "written_at":format!("2026-12-14T{at}:00+09:00"),
        })
    }

    fn record() -> DayRecord {
        serde_json::from_value(json!({
            "date":"2026-12-14",
            "mode":"Live",
            "judgments":[judgment("Claude_Opus_5.5_High", "down", "08:30")],
            "midday_judgments":[judgment("Claude Opus 5.5 High", "down", "12:40")],
            "plan":{
                "date":"2026-12-14",
                "decision":{"Trade":{"regime":"up","share":0.75,"voters":[]}},
                "instrument":{"code":"122630","strategy":{"kind":"OpenEntry"}},
                "budget_krw":1_000_000
            },
            "midday_outcome":{"Applied":{"decision":{"Trade":{"regime":"sideways","share":1.0,"voters":[]}}}},
            "fills":[], "realized_pnl_krw":0.0, "carryover":false,
            "index_open":1000.0, "index_close":1000.0,
        })).unwrap()
    }

    fn series(price: impl Fn(NaiveTime) -> (f64, f64)) -> Vec<Bar> {
        let mut time = parse_hm("09:00").unwrap();
        let end = parse_hm("15:16").unwrap();
        let mut result = Vec::new();
        while time <= end {
            let (open, close) = price(time);
            result.push(Bar { time, open, close, high: open.max(close), low: open.min(close), volume: 1 });
            time += Duration::minutes(1);
        }
        result
    }

    fn fixture() -> (Settings, BTreeMap<String, Vec<Bar>>, Vec<Bar>) {
        let mut s = Settings { mode: TradingMode::Live, ..Default::default() };
        s.mapping.up.strategy = StrategyKind::OpenEntry;
        s.mapping.down.strategy = StrategyKind::OpenEntry;
        s.mapping.sideways.code = "sideways".into();
        s.times.sideways_entry_until = None;
        s.backtest_slippage_pct = 0.0;
        s.fee_rate = 0.001;
        let prices = |changes: &[(&str, f64, f64)]| series(|time| {
            changes.iter().find(|(at, _, _)| time == parse_hm(at).unwrap())
                .map_or((10_000.0, 10_000.0), |(_, open, close)| (*open, *close))
        });
        let bars = BTreeMap::from([
            ("122630".into(), prices(&[("12:51", 10_100.0, 10_000.0)])),
            ("069500".into(), prices(&[("12:51", 10_050.0, 10_000.0)])),
            (s.mapping.down.code.clone(), prices(&[("15:15", 10_030.0, 10_000.0), ("15:16", 9_000.0, 9_000.0)])),
            (s.mapping.sideways.code.clone(), series(|time| {
                if time == parse_hm("14:01").unwrap() {
                    (9_910.0, 9_950.0)
                } else if time >= parse_hm("13:14").unwrap() {
                    (9_950.0, 9_950.0)
                } else {
                    (10_000.0, 10_000.0)
                }
            })),
        ]);
        (s, bars, series(|_| (1000.0, 1000.0)))
    }

    #[test]
    fn switches_one_portfolio_and_preserves_same_regime_holdings() {
        let (settings, bars, index) = fixture();
        let [a, b, c, d] = simulate(&record(), &bars, &index, &settings).unwrap();
        let net = |buy: f64, sell: f64| 100.0 * (sell - buy) - 0.1 * (buy + sell);
        let afternoon = net(9_950.0, 9_910.0);
        for (outcome, trades, wins, pnl) in [
            (a, 2, 1, net(10_000.0, 10_100.0) + afternoon),
            (b, 2, 1, net(10_000.0, 10_050.0) + afternoon),
            (c, 1, 1, net(10_000.0, 10_030.0)),
            (d, 1, 1, net(10_000.0, 10_030.0)),
        ] {
            assert_eq!((outcome.trades, outcome.wins), (trades, wins));
            assert!((outcome.pnl - pnl).abs() < 1e-7, "{} vs {pnl}", outcome.pnl);
        }
    }

    #[test]
    fn incomplete_data_or_another_opus_effort_cannot_count_as_zero() {
        let (settings, mut bars, index) = fixture();
        let mut day = record();
        day.midday_judgments[0].model_id = "Claude-Opus-5.5-Max".into();
        let err = simulate(&day, &bars, &index, &settings).err().unwrap();
        assert!(err.contains("정오") && err.contains("Opus"), "{err}");

        bars.get_mut("069500").unwrap().remove(10);
        let err = simulate(&record(), &bars, &index, &settings).err().unwrap();
        assert!(err.contains("069500") && err.contains("09:10"), "{err}");
    }
}
