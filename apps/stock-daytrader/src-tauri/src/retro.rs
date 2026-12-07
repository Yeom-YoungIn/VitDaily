//! 하루 회고 계산: 그날 분봉으로 최선 거래·실제 거래·규칙별 손익을 비교한다.

use std::path::Path;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};

use crate::backtest::{simulate_day, DayInput};
use crate::broker::{Fill, Side};
use crate::config::{Instrument, Mapping, RiskSettings, Times, TradingMode};
use crate::journal::{DayRecord, MiddayOutcome};
use crate::judgment::Regime;
use crate::risk::{exit_ko, DayTimes};
use crate::strategy::Bar;
use crate::vote::{Decision, RestReason};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BestTrade {
    pub buy_time: NaiveTime,
    pub buy_price: f64,
    pub sell_time: NaiveTime,
    pub sell_price: f64,
    pub return_pct: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActualTrade {
    pub entry_time: NaiveTime,
    pub entry_price: f64,
    pub exit_time: Option<NaiveTime>,
    pub exit_price: Option<f64>,
    pub return_pct: Option<f64>,
    pub exit_reason: Option<String>,
    pub pnl_krw: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RuleResult {
    pub label: String,
    pub pnl_krw: f64,
    pub exit_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Retro {
    pub date: NaiveDate,
    pub code: Option<String>,
    pub name: String,
    pub regime: Option<Regime>,
    pub bars: Vec<Bar>,
    pub fills: Vec<Fill>,
    pub best: Option<BestTrade>,
    pub actual: Option<ActualTrade>,
    /// best.return_pct − actual.return_pct(체결 없으면 best 전체)
    pub missed_pct: Option<f64>,
    pub rules: Vec<RuleResult>,
    /// 아침 계획이 쉬기였으면 그 사유. 화면이 휴장일과 쉬는 판단을 구분한다.
    pub rest: Option<RestReason>,
}

/// 외부 AI가 `retros/<date>/`에 쓴 회고 설명.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetroNote {
    pub model: String,
    pub written_at: DateTime<FixedOffset>,
    pub summary: String,
    pub buy_reason: String,
    pub sell_reason: String,
    #[serde(default)]
    pub suggestions: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RetroView {
    pub retro: Retro,
    pub notes: Vec<RetroNote>,
}

pub fn load_notes(shared_dir: &Path, mode: TradingMode, date: NaiveDate) -> Vec<RetroNote> {
    let Ok(entries) = std::fs::read_dir(shared_dir.join("retros").join(date.to_string()).join(crate::storage::mode_dir(mode))) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
    paths.sort();
    // 같은 모델의 파일이 여러 개면 가장 늦게 쓴 것만 남긴다.
    let mut latest: std::collections::BTreeMap<String, RetroNote> = std::collections::BTreeMap::new();
    for p in paths {
        match crate::storage::read_json::<RetroNote>(&p) {
            Ok(Some(n)) if latest.get(&n.model).is_none_or(|old| n.written_at > old.written_at) => {
                latest.insert(n.model.clone(), n);
            }
            Ok(_) => {}
            Err(e) => log::warn!("retro note {} unreadable: {e:#}", p.display()),
        }
    }
    latest.into_values().collect()
}

/// 회고 대상 종목·장 유형: 정오에 적용된 거래 계획이 있으면 그것, 없으면 오전 계획.
pub fn retro_plan(record: &DayRecord, mapping: &Mapping, times: &Times) -> (Option<Instrument>, Option<Regime>) {
    if let Some(MiddayOutcome::Applied { decision: Decision::Trade { regime, .. }, instrument }) = &record.midday_outcome {
        if let Some(instrument) = instrument {
            return (Some(instrument.clone()), Some(*regime));
        }
        // 이전 일지는 정오 종목을 저장하지 않아 수동 재개 이전의 매수로만 식별한다.
        let legacy = crate::clock::parse_hm(&times.midday_plan).ok().and_then(|start| {
            let resume = record.manual_resumes.iter().filter(|&&t| t >= start).min().copied();
            let mut codes = record.fills.iter()
                .filter(|f| f.side == Side::Buy && f.time >= start && resume.is_none_or(|t| f.time < t))
                .map(|f| &f.code);
            let code = codes.next()?;
            if codes.any(|other| other != code) {
                return None;
            }
            let mut instrument = match regime {
                Regime::Up => mapping.up.clone(),
                Regime::Down => mapping.down.clone(),
                Regime::Sideways => mapping.sideways.clone(),
            };
            instrument.code.clone_from(code);
            instrument.name = record.plan.instrument.as_ref()
                .filter(|i| &i.code == code)
                .map(|i| i.name.clone()).unwrap_or_default();
            Some(instrument)
        });
        return (legacy, Some(*regime));
    }
    match &record.plan.decision {
        Decision::Trade { regime, .. } => (record.plan.instrument.clone(), Some(*regime)),
        Decision::Rest { .. } => (None, None),
    }
}

pub fn compute(record: &DayRecord, bars: &[Bar], index: &[Bar], mapping: &Mapping, risk: &RiskSettings, times: &Times, fee_rate: f64, slippage_pct: f64) -> Retro {
    let (instrument, regime) = retro_plan(record, mapping, times);
    let instrument = instrument.as_ref();
    let best = best_trade(bars);
    let actual = instrument.and_then(|i| actual_trade(record, &i.code));
    let missed_pct = best.as_ref().map(|b| b.return_pct - actual.as_ref().and_then(|a| a.return_pct).unwrap_or(0.0));
    let rules = match (instrument, regime) {
        // 규칙 결과는 "현재 규칙" 기준이라 종목은 그날 것, 전략은 지금 매핑 것을 쓴다.
        (Some(i), Some(regime)) => {
            let strategy = match regime {
                Regime::Up => &mapping.up,
                Regime::Down => &mapping.down,
                Regime::Sideways => &mapping.sideways,
            }.strategy.clone();
            rules(record, regime, &Instrument { strategy, ..i.clone() }, bars, index, risk, times, fee_rate, slippage_pct)
        }
        _ => vec![],
    };
    Retro {
        date: record.date,
        code: instrument.map(|i| i.code.clone()),
        name: instrument.map(|i| i.name.clone()).unwrap_or_default(),
        regime,
        bars: bars.to_vec(),
        fills: record.fills.iter().filter(|f| Some(&f.code) == instrument.map(|i| &i.code)).cloned().collect(),
        best,
        actual,
        missed_pct,
        rules,
        rest: match &record.plan.decision {
            Decision::Rest { reason } => Some(reason.clone()),
            _ => None,
        },
    }
}

// 지금까지의 최저 low를 들고 가며 i < j 쌍 중 high[j]/low[i]가 최대인 것을 찾는다.
fn best_trade(bars: &[Bar]) -> Option<BestTrade> {
    let mut min_low: Option<&Bar> = None;
    let mut best: Option<(&Bar, &Bar)> = None;
    let ratio = |(buy, sell): (&Bar, &Bar)| sell.high / buy.low;
    for bar in bars {
        if let Some(low) = min_low.filter(|l| l.low > 0.0) {
            if best.is_none_or(|b| ratio((low, bar)) > ratio(b)) {
                best = Some((low, bar));
            }
        }
        if min_low.is_none_or(|l| bar.low < l.low) {
            min_low = Some(bar);
        }
    }
    best.filter(|&b| ratio(b) > 1.0).map(|(buy, sell)| BestTrade {
        buy_time: buy.time,
        buy_price: buy.low,
        sell_time: sell.time,
        sell_price: sell.high,
        return_pct: (ratio((buy, sell)) - 1.0) * 100.0,
    })
}

fn actual_trade(record: &DayRecord, code: &str) -> Option<ActualTrade> {
    let mut mine = record.fills.iter().filter(|f| f.code == code);
    let entry = mine.clone().find(|f| f.side == Side::Buy)?;
    let exit = mine.rfind(|f| f.side == Side::Sell && f.time >= entry.time);
    Some(ActualTrade {
        entry_time: entry.time,
        entry_price: entry.price,
        exit_time: exit.map(|f| f.time),
        exit_price: exit.map(|f| f.price),
        return_pct: exit.map(|f| (f.price / entry.price - 1.0) * 100.0),
        exit_reason: record.exit_reason.map(|e| exit_ko(e).to_string()),
        pnl_krw: record.realized_pnl_krw,
    })
}

#[allow(clippy::too_many_arguments)]
fn rules(record: &DayRecord, regime: Regime, instrument: &crate::config::Instrument, bars: &[Bar], index: &[Bar], risk: &RiskSettings, times: &Times, fee_rate: f64, slippage_pct: f64) -> Vec<RuleResult> {
    let input = DayInput { date: record.date, regime, instrument: instrument.clone(), bars, index, budget_krw: record.plan.budget_krw };
    let sim = match simulate_day(&input, risk, times, fee_rate, slippage_pct) {
        Ok(sim) => sim,
        Err(e) => {
            log::warn!("회고 규칙 시뮬레이션 실패: {e:#}");
            return vec![];
        }
    };
    let mut rules = vec![RuleResult { label: "현재 규칙".into(), pnl_krw: sim.pnl, exit_reason: sim.exit.map(|e| exit_ko(e).to_string()) }];
    let force_close = DayTimes::from(times).map(|t| t.force_close);
    let held = sim.fills.iter().find(|f| f.side == Side::Buy).zip(force_close.ok()).and_then(|(buy, close)| {
        let sell = bars.iter().rfind(|b| b.time <= close)?.close * (1.0 - slippage_pct / 100.0);
        Some(buy.qty as f64 * (sell - buy.price) - fee_rate * buy.qty as f64 * (buy.price + sell))
    });
    if let Some(pnl_krw) = held {
        rules.push(RuleResult { label: "15:15까지 보유".into(), pnl_krw, exit_reason: None });
    }
    rules
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Instrument, Settings};
    use crate::session::DayPlan;
    use crate::strategy::StrategyKind;
    use std::collections::BTreeMap;

    #[test]
    fn load_notes_skips_invalid_and_keeps_latest() {
        let root = tempfile::tempdir().unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let d = root.path().join("retros").join(date.to_string());
        let d = d.join("paper");
        std::fs::create_dir_all(&d).unwrap();
        let note = |model: &str, at: &str| format!(r#"{{"model":"{model}","written_at":"2026-12-02T{at}+09:00","summary":"{at}","buy_reason":"b","sell_reason":"s"}}"#);
        std::fs::write(d.join("a-early.json"), note("a", "10:00:00")).unwrap();
        std::fs::write(d.join("a-late.json"), note("a", "16:00:00")).unwrap();
        std::fs::write(d.join("b.json"), note("b", "11:00:00")).unwrap();
        std::fs::write(d.join("bad.json"), "{broken").unwrap();
        assert!(load_notes(root.path(), TradingMode::Live, date).is_empty());
        let notes = load_notes(root.path(), TradingMode::Paper, date);
        assert_eq!(notes.iter().map(|n| (n.model.as_str(), n.summary.as_str())).collect::<Vec<_>>(), [("a", "16:00:00"), ("b", "11:00:00")]);
    }

    fn t(s: &str) -> NaiveTime {
        NaiveTime::parse_from_str(s, "%H:%M").unwrap()
    }

    fn bar(time: &str, o: f64, h: f64, l: f64, c: f64) -> Bar {
        Bar { time: t(time), open: o, high: h, low: l, close: c, volume: 1 }
    }

    fn record(decision: Decision, instrument: Option<Instrument>, fills: Vec<Fill>) -> DayRecord {
        let date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        DayRecord {
            date,
            judgments: vec![],
            plan: DayPlan { date, decision, instrument, budget_krw: 1_000_000 },
            fills,
            carry_fill_costs: BTreeMap::new(),
            exit_reason: None,
            realized_pnl_krw: 200.0,
            carryover_pnl_krw: 0.0,
            index_open: None,
            index_close: None,
            actual_regime: None,
            carryover: false,
            mode: Default::default(),
            midday_judgments: vec![],
            midday_outcome: None,
            midday_index: None,
            midday_actual_regime: None,
            manual_resumes: vec![],
        }
    }

    fn inst() -> Instrument {
        Instrument { code: "122630".into(), name: "레버리지".into(), strategy: StrategyKind::OpenEntry }
    }

    fn trade() -> Decision {
        Decision::Trade { regime: Regime::Up, share: 1.0, voters: vec![] }
    }

    fn run(rec: &DayRecord, bars: &[Bar]) -> Retro {
        let s = Settings::default();
        compute(rec, bars, bars, &s.mapping, &s.risk, &s.times, 0.001, 0.0)
    }

    fn fill(side: Side, price: f64, time: &str) -> Fill {
        Fill { side, code: "122630".into(), qty: 10, price, time: t(time) }
    }

    #[test]
    fn rest_day_carries_its_reason() {
        let closed = record(Decision::Rest { reason: RestReason::NotTradingDay }, None, vec![]);
        assert_eq!(run(&closed, &[]).rest, Some(RestReason::NotTradingDay));
        assert_eq!(run(&record(trade(), Some(inst()), vec![]), &[]).rest, None);
    }

    #[test]
    fn best_buys_low_then_sells_later_high() {
        let bars = [bar("09:01", 100.0, 105.0, 100.0, 100.0), bar("09:02", 100.0, 100.0, 99.0, 100.0), bar("09:05", 100.0, 103.0, 100.0, 102.0)];
        let best = run(&record(trade(), Some(inst()), vec![]), &bars).best.unwrap();
        assert_eq!((best.buy_price, best.sell_price, best.sell_time), (99.0, 103.0, t("09:05")));
        assert!((best.return_pct - 4.04).abs() < 0.01, "{}", best.return_pct);
    }

    #[test]
    fn falling_day_has_no_best() {
        let bars = [bar("09:01", 100.0, 100.0, 99.0, 99.0), bar("09:02", 98.0, 98.0, 97.0, 97.0), bar("09:03", 96.0, 96.0, 95.0, 95.0)];
        assert_eq!(run(&record(trade(), Some(inst()), vec![]), &bars).best, None);
    }

    #[test]
    fn no_bars_no_best() {
        let r = run(&record(trade(), Some(inst()), vec![]), &[]);
        assert_eq!((r.best, r.actual), (None, None));
    }

    #[test]
    fn rest_day_has_no_instrument() {
        let bars = [bar("09:01", 100.0, 101.0, 99.0, 100.0)];
        let r = run(&record(Decision::Rest { reason: RestReason::NoJudgments }, None, vec![]), &bars);
        assert_eq!(r.code, None);
        assert!(r.rules.is_empty());
    }

    #[test]
    fn actual_and_missed_from_fills() {
        // best: 100 -> 104 = 4%, 실제: 100 -> 102 = 2%
        let bars = [bar("09:01", 100.0, 100.0, 100.0, 100.0), bar("09:30", 104.0, 104.0, 104.0, 104.0)];
        let fills = vec![fill(Side::Buy, 100.0, "09:20"), fill(Side::Sell, 102.0, "10:00")];
        let r = run(&record(trade(), Some(inst()), fills), &bars);
        let a = r.actual.unwrap();
        assert!((a.return_pct.unwrap() - 2.0).abs() < 1e-9);
        assert_eq!(a.pnl_krw, 200.0);
        assert!((r.missed_pct.unwrap() - 2.0).abs() < 1e-9);
    }

    #[test]
    fn midday_applied_trade_is_retro_instrument() {
        let mut up = Settings::default().mapping.up;
        up.code = "069500".into();
        let bars = [bar("13:01", 100.0, 100.0, 100.0, 100.0), bar("13:30", 104.0, 104.0, 104.0, 104.0)];
        let fills = vec![Fill { side: Side::Buy, code: up.code.clone(), qty: 10, price: 100.0, time: t("13:05") }, Fill { side: Side::Sell, code: up.code.clone(), qty: 10, price: 102.0, time: t("13:20") }];
        let mut rec = record(Decision::Rest { reason: RestReason::NoJudgments }, None, fills);
        rec.midday_outcome = Some(serde_json::from_value(serde_json::json!({ "Applied": { "decision": trade() } })).unwrap());
        let r = run(&rec, &bars);
        assert_eq!((r.code, r.regime), (Some(up.code), Some(Regime::Up)));
        assert!(r.actual.is_some());

        rec.fills.clear();
        assert_eq!(run(&rec, &[]).code, None);
    }

    #[test]
    fn fills_filtered_to_instrument() {
        let mut fills = vec![fill(Side::Buy, 100.0, "09:20")];
        fills.insert(0, Fill { side: Side::Sell, code: "252670".into(), qty: 5, price: 50.0, time: t("09:01") });
        let r = run(&record(trade(), Some(inst()), fills), &[]);
        assert_eq!(r.fills.iter().map(|f| f.code.as_str()).collect::<Vec<_>>(), ["122630"]);
    }

    #[test]
    fn rules_include_current_and_hold() {
        let bars: Vec<Bar> = (9 * 60..=15 * 60 + 30)
            .map(|m| {
                let p = 10_000.0 + (m - 9 * 60) as f64;
                Bar { time: NaiveTime::from_hms_opt(m / 60, m % 60, 0).unwrap(), open: p, high: p, low: p, close: p, volume: 1 }
            })
            .collect();
        let r = run(&record(trade(), Some(inst()), vec![]), &bars);
        assert_eq!(r.rules[0].label, "현재 규칙");
        assert_eq!(r.rules[1].label, "15:15까지 보유");
        assert!(r.rules[1].pnl_krw > 0.0, "{}", r.rules[1].pnl_krw);
    }

    #[test]
    fn rules_use_current_strategy_not_recorded_one() {
        let bars: Vec<Bar> = (9 * 60..=15 * 60 + 30)
            .map(|m| {
                let p = 10_000.0 + (m - 9 * 60) as f64;
                Bar { time: NaiveTime::from_hms_opt(m / 60, m % 60, 0).unwrap(), open: p, high: p, low: p, close: p, volume: 1 }
            })
            .collect();
        let recorded = Instrument { strategy: StrategyKind::RangeRevert { band_pct: 0.3 }, ..inst() };
        let r = run(&record(trade(), Some(recorded), vec![]), &bars);
        assert_eq!(r.code.as_deref(), Some("122630"));
        assert_eq!(r.rules.len(), 2, "현재 매핑의 OpenEntry로 매수해야 보유 결과가 생긴다");
    }
}
