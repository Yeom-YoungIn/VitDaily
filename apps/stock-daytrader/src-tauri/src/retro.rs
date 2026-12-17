//! 하루 회고 계산: 그날 분봉으로 최선 거래·실제 거래·규칙별 손익을 비교한다.

mod shadow;
use std::collections::BTreeMap;
use std::path::Path;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};

use crate::backtest::{simulate_day, DayInput};
use crate::broker::{Fill, Side};
use crate::config::{Instrument, Mapping, RiskSettings, Times, TradingMode};
use crate::events::{Event, Level};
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

/// 매핑 종목 하나를 그날 샀다면: 설정된 전략으로 거래한 결과와 시가에 사서 강제 청산까지 들고 있은 결과.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstrumentOutcome {
    pub regime: Regime,
    pub code: String,
    pub name: String,
    pub strategy_pnl_krw: Option<f64>,
    pub strategy_exit: Option<String>,
    pub hold_pnl_krw: Option<f64>,
}

/// 정오에 계획을 바꾼 날, 오전 계획대로 하루를 보냈다면(시뮬레이션)과 실제 실현 손익.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MiddayReview {
    pub morning_kept_pnl_krw: Option<f64>,
    pub actual_pnl_krw: f64,
}

/// 그날 경고·오류 이벤트를 같은 메시지끼리 묶은 것.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OpsIssue {
    pub level: Level,
    pub service: String,
    pub message: String,
    pub count: usize,
    pub first: NaiveTime,
    pub last: NaiveTime,
}

/// 모델 하나의 판단과 채점(실제 장 유형이 없으면 hit은 None).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Pick {
    pub model: String,
    pub regime: Regime,
    pub confidence: Option<f64>,
    pub hit: Option<bool>,
    /// 재계획 지수 대비 종가로 본 적중. 정오 판단에만 있다.
    pub replan_hit: Option<bool>,
}

/// 오전(시가→종가)·정오(정오→종가) 판단 채점.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Scoring {
    pub morning: Vec<Pick>,
    pub morning_decision: Option<Regime>,
    pub actual: Option<Regime>,
    pub midday: Vec<Pick>,
    /// 정오에 계획을 바꿨을 때만 그 장 유형
    pub midday_decision: Option<Regime>,
    pub midday_actual: Option<Regime>,
    /// 재계획 시점 지수 대비 종가(오후 매매가 겪은 방향)
    pub replan_actual: Option<Regime>,
    /// 모드 비교 카드와 같은 정오 결과 문구(재계획 X / 오전 유지 / 재계획 거부(사유)). 없거나 생략이면 None.
    pub midday_outcome: Option<String>,
}

/// 회고 구간 하나: 그 구간 종목의 분봉·체결·최선 거래·규칙 결과.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Segment {
    /// 정오에 종목을 바꾼 날만 "오전"/"오후"
    pub label: Option<String>,
    pub code: String,
    pub name: String,
    pub regime: Regime,
    pub bars: Vec<Bar>,
    pub fills: Vec<Fill>,
    pub best: Option<BestTrade>,
    pub actual: Option<ActualTrade>,
    /// best.return_pct − actual.return_pct(체결 없으면 best 전체)
    pub missed_pct: Option<f64>,
    pub rules: Vec<RuleResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Retro {
    pub date: NaiveDate,
    /// 회고 대상 종목이 없으면(쉬는 날) 비어 있다.
    pub segments: Vec<Segment>,
    /// 아침 계획이 쉬기였으면 그 사유. 화면이 휴장일과 쉬는 판단을 구분한다.
    pub rest: Option<RestReason>,
    pub instruments: Vec<InstrumentOutcome>,
    pub midday: Option<MiddayReview>,
    pub issues: Vec<OpsIssue>,
    pub scoring: Scoring,
    pub shadow: Vec<shadow::Comparison>,
}

/// 외부 AI가 `retros/<date>/`에 쓴 회고 설명.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetroNote {
    pub model: String,
    pub written_at: DateTime<FixedOffset>,
    pub summary: String,
    #[serde(default)]
    pub judgment_review: String,
    #[serde(default)]
    pub causes: Vec<RetroCause>,
    /// 옛 형식(2026-12-07 이전) 회고에만 있다.
    #[serde(default)]
    pub buy_reason: Option<String>,
    #[serde(default)]
    pub sell_reason: Option<String>,
    #[serde(default)]
    pub suggestions: Vec<String>,
}

/// 손익 차이가 난 단계(판단·종목·전략·주문)와 설명.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetroCause {
    pub stage: String,
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct RetroView {
    pub retro: Retro,
    pub notes: Vec<RetroNote>,
    /// 그날 모의·실전 기록이 둘 다 있을 때만 [모의, 실전] 순서로 채운다.
    pub modes: Vec<ModeSummary>,
}

/// 모의 vs 실전 비교 한 칸.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModeSummary {
    pub mode: TradingMode,
    pub morning: String,
    pub midday: Option<String>,
    pub buys: usize,
    pub sells: usize,
    pub realized_pnl_krw: f64,
    pub order_failures: usize,
    /// 가장 많이 나온 거부 코드와 횟수(예: "APBK0952 38")
    pub top_failure: Option<String>,
    pub exit: Option<String>,
}

fn midday_label(outcome: Option<&MiddayOutcome>) -> Option<String> {
    use crate::judgment::regime_ko;
    match outcome? {
        MiddayOutcome::Applied { decision: Decision::Trade { regime, .. }, .. } => Some(format!("재계획 {}", regime_ko(*regime))),
        MiddayOutcome::Applied { .. } => Some("재계획 쉼".to_string()),
        MiddayOutcome::KeptMorning { reason, vote: Some(_) } => Some(format!("오전 유지 ({reason})")),
        MiddayOutcome::KeptMorning { .. } => Some("오전 유지".to_string()),
        MiddayOutcome::Refused { reason } => Some(format!("재계획 거부({reason})")),
        MiddayOutcome::Skipped { .. } => None,
    }
}

pub fn mode_summary(record: &DayRecord, events: &[Event]) -> ModeSummary {
    use crate::judgment::regime_ko;
    let morning = match (&record.plan.decision, &record.plan.instrument) {
        (Decision::Trade { regime, .. }, Some(i)) => format!("{} → {}", regime_ko(*regime), i.code),
        (Decision::Trade { regime, .. }, None) => regime_ko(*regime).to_string(),
        (Decision::Rest { reason: RestReason::SidewaysVote { .. } }, _) => "횡보 판단으로 쉼".into(),
        (Decision::Rest { .. }, _) => "쉼".to_string(),
    };
    let midday = midday_label(record.midday_outcome.as_ref());
    // 주문 실패 메시지 끝의 "KIS <거부 코드> <사유>"에서 코드를 센다. 앞쪽 오류 맥락에도 "KIS "가 있을 수 있어 마지막 것을 쓴다.
    let failures: Vec<&Event> = events.iter().filter(|e| e.message.starts_with("주문 실패") || e.message.starts_with("주문 결과 불명")).collect();
    let mut codes: BTreeMap<&str, usize> = BTreeMap::new();
    for e in &failures {
        if let Some(code) = e.message.rsplit_once("KIS ").and_then(|(_, rest)| rest.split_whitespace().next()) {
            *codes.entry(code).or_default() += 1;
        }
    }
    let top_failure = codes.into_iter().max_by_key(|&(code, n)| (n, std::cmp::Reverse(code))).map(|(code, n)| format!("{code} {n}"));
    ModeSummary {
        mode: record.mode,
        morning,
        midday,
        buys: record.fills.iter().filter(|f| f.side == Side::Buy).count(),
        sells: record.fills.iter().filter(|f| f.side == Side::Sell).count(),
        realized_pnl_krw: record.realized_pnl_krw,
        order_failures: failures.len(),
        top_failure,
        exit: record.exit_reason.map(|e| exit_ko(e).to_string()),
    }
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

/// 회고 구간 계획: 종목·장 유형과 분봉 범위 [from, until). None이면 그쪽 끝이 열려 있다.
struct Leg {
    label: Option<&'static str>,
    instrument: Instrument,
    regime: Regime,
    from: Option<NaiveTime>,
    until: Option<NaiveTime>,
}

/// 회고 구간: 정오에 적용된 거래 계획이 있으면 그것, 없으면 오전 계획.
fn retro_plan(record: &DayRecord, mapping: &Mapping, times: &Times) -> Vec<Leg> {
    let whole = |instrument, regime| Leg { label: None, instrument, regime, from: None, until: None };
    if let Some(MiddayOutcome::Applied { decision: Decision::Trade { regime, .. }, instrument }) = &record.midday_outcome {
        // 이전 일지는 정오 종목을 저장하지 않아 수동 재개 이전의 매수로만 식별한다.
        let afternoon = instrument.clone().or_else(|| crate::clock::parse_hm(&times.midday_plan).ok().and_then(|start| {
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
        }));
        let Some(afternoon) = afternoon else { return vec![] };
        let morning = match (&record.plan.decision, &record.plan.instrument) {
            (Decision::Trade { regime, .. }, Some(i)) => Some((i, *regime)),
            _ => None,
        };
        // 종목이 바뀌었거나 오전에 쉬었으면 정오 계획 시각에서 나눠 오후 구간에 오전 분봉이 섞이지 않게 한다.
        return match crate::clock::parse_hm(&times.midday_plan) {
            Ok(midday) if morning.is_none_or(|(i, _)| i.code != afternoon.code) => {
                let mut legs: Vec<Leg> = morning.map(|(i, regime)| Leg { label: Some("오전"), instrument: i.clone(), regime, from: None, until: Some(midday) }).into_iter().collect();
                legs.push(Leg { label: Some("오후"), instrument: afternoon, regime: *regime, from: Some(midday), until: None });
                legs
            }
            _ => vec![whole(afternoon, *regime)],
        };
    }
    match &record.plan.decision {
        Decision::Trade { regime, .. } => record.plan.instrument.clone().map(|i| whole(i, *regime)).into_iter().collect(),
        Decision::Rest { .. } => vec![],
    }
}

/// 회고에 필요한 종목 분봉: 지금 매핑 세 종목과 그날 회고 대상 종목.
pub fn retro_codes(record: &DayRecord, mapping: &Mapping, times: &Times) -> std::collections::BTreeSet<String> {
    let mut codes: std::collections::BTreeSet<String> = [&mapping.up, &mapping.down, &mapping.sideways].into_iter().map(|i| i.code.clone()).collect();
    codes.extend(record.plan.decision.rested_instrument().map(|i| i.code.clone()));
    codes.extend(retro_plan(record, mapping, times).into_iter().map(|leg| leg.instrument.code));
    codes
}

/// `day_bars`는 종목 코드별 그날 분봉, `events`는 그 엔진의 그날 이벤트다.
#[allow(clippy::too_many_arguments)]
pub fn compute(market: crate::config::Market, record: &DayRecord, day_bars: &BTreeMap<String, Vec<Bar>>, index: &[Bar], events: &[Event], mapping: &Mapping, risk: &RiskSettings, times: &Times, fee_rate: f64, slippage_pct: f64) -> Retro {
    Retro {
        date: record.date,
        segments: retro_plan(record, mapping, times).into_iter().map(|leg| segment(record, leg, day_bars, index, mapping, risk, times, fee_rate, slippage_pct)).collect(),
        rest: match &record.plan.decision {
            Decision::Rest { reason } => Some(reason.clone()),
            _ => None,
        },
        instruments: instrument_outcomes(record, day_bars, index, mapping, risk, times, fee_rate, slippage_pct),
        midday: midday_review(record, day_bars, index, mapping, risk, times, fee_rate, slippage_pct),
        issues: ops_issues(events),
        scoring: scoring(record),
        shadow: shadow::Replay {
            market, record, bars: day_bars, index, mapping, risk, times, fee: fee_rate, slip: slippage_pct,
        }.compare(),
    }
}

/// 구간 범위 안의 분봉으로 최선 거래·규칙을 계산한다. 체결은 종목으로만 고른다(오전 종목은 정오 시각 이후에 팔린다).
#[allow(clippy::too_many_arguments)]
fn segment(record: &DayRecord, leg: Leg, day_bars: &BTreeMap<String, Vec<Bar>>, index: &[Bar], mapping: &Mapping, risk: &RiskSettings, times: &Times, fee_rate: f64, slippage_pct: f64) -> Segment {
    let all: &[Bar] = day_bars.get(&leg.instrument.code).map_or(&[], Vec::as_slice);
    let after = |t: NaiveTime| leg.from.is_none_or(|f| t >= f);
    let bars: Vec<Bar> = all.iter().filter(|b| after(b.time) && leg.until.is_none_or(|u| b.time < u)).cloned().collect();
    let best = best_trade(&bars);
    let actual = actual_trade(record, &leg.instrument.code);
    let missed_pct = best.as_ref().map(|b| b.return_pct - actual.as_ref().and_then(|a| a.return_pct).unwrap_or(0.0));
    // 오전 구간은 정오 봉에서 강제 청산되게 그 봉까지 넣고 강제 청산 시각을 정오로 당긴다.
    let rule_bars: Vec<Bar> = all.iter().filter(|b| after(b.time) && leg.until.is_none_or(|u| b.time <= u)).cloned().collect();
    let rule_index: Vec<Bar> = index.iter().filter(|b| after(b.time)).cloned().collect();
    let rule_times = leg.until.map_or_else(|| times.clone(), |u| Times { force_close: u.format("%H:%M").to_string(), ..times.clone() });
    // 규칙 결과는 "현재 규칙" 기준이라 종목은 그날 것, 전략은 지금 매핑 것을 쓴다.
    let instrument = Instrument { strategy: mapped(mapping, leg.regime).strategy.clone(), ..leg.instrument.clone() };
    Segment {
        label: leg.label.map(str::to_owned),
        rules: rules(record, leg.regime, &instrument, &rule_bars, &rule_index, risk, &rule_times, fee_rate, slippage_pct),
        fills: record.fills.iter().filter(|f| f.code == leg.instrument.code).cloned().collect(),
        code: leg.instrument.code,
        name: leg.instrument.name,
        regime: leg.regime,
        bars,
        best,
        actual,
        missed_pct,
    }
}

fn scoring(record: &DayRecord) -> Scoring {
    let picks = |judgments: &[crate::judgment::Judgment], actual: Option<Regime>, replan: Option<Regime>| -> Vec<Pick> {
        judgments.iter()
            .filter_map(|j| Some(Pick { model: j.model_id.clone(), regime: j.regime?, confidence: j.confidence, hit: actual.map(|a| j.regime == Some(a)), replan_hit: replan.map(|a| j.regime == Some(a)) }))
            .collect()
    };

    Scoring {
        morning: picks(&record.judgments, record.actual_regime, None),
        morning_decision: record.plan.decision.prediction(),
        actual: record.actual_regime,
        midday: picks(&record.midday_judgments, record.midday_actual_regime, record.replan_actual_regime),
        midday_decision: match &record.midday_outcome {
            Some(MiddayOutcome::Applied { decision, .. } | MiddayOutcome::KeptMorning { vote: Some(decision), .. }) => decision.prediction(),
            _ => None,
        },
        midday_actual: record.midday_actual_regime,
        replan_actual: record.replan_actual_regime,
        midday_outcome: midday_label(record.midday_outcome.as_ref()),
    }
}

fn mapped(mapping: &Mapping, regime: Regime) -> &Instrument {
    match regime {
        Regime::Up => &mapping.up,
        Regime::Down => &mapping.down,
        Regime::Sideways => &mapping.sideways,
    }
}

#[allow(clippy::too_many_arguments)]
fn simulate(record: &DayRecord, regime: Regime, instrument: &Instrument, bars: &[Bar], index: &[Bar], risk: &RiskSettings, times: &Times, fee_rate: f64, slippage_pct: f64) -> Option<crate::backtest::DayResult> {
    let input = DayInput { date: record.date, regime, instrument: instrument.clone(), bars, index, budget_krw: record.plan.budget_krw };
    simulate_day(&input, risk, times, fee_rate, slippage_pct).map_err(|e| log::warn!("회고 시뮬레이션 실패 {}: {e:#}", instrument.code)).ok()
}

/// `buy_price`(슬리피지 반영)에 산 `qty`주를 강제 청산 시각 직전 분봉 종가에 판 손익.
fn hold_to_close(qty: f64, buy_price: f64, bars: &[Bar], times: &Times, fee_rate: f64, slippage_pct: f64) -> Option<f64> {
    let close = DayTimes::from(times).ok()?.force_close;
    let sell = bars.iter().rfind(|b| b.time <= close)?.close * (1.0 - slippage_pct / 100.0);
    Some(qty * (sell - buy_price) - fee_rate * qty * (buy_price + sell))
}

#[allow(clippy::too_many_arguments)]
fn instrument_outcomes(record: &DayRecord, day_bars: &BTreeMap<String, Vec<Bar>>, index: &[Bar], mapping: &Mapping, risk: &RiskSettings, times: &Times, fee_rate: f64, slippage_pct: f64) -> Vec<InstrumentOutcome> {
    [Regime::Up, Regime::Down, Regime::Sideways].into_iter().map(|regime| {
        let i = match (regime, record.plan.decision.rested_instrument()) {
            (Regime::Sideways, Some(original)) => original,
            _ => mapped(mapping, regime),
        };
        let bars = day_bars.get(&i.code).filter(|b| !b.is_empty());
        let sim = bars.and_then(|bars| simulate(record, regime, i, bars, index, risk, times, fee_rate, slippage_pct));
        let hold = bars.and_then(|bars| {
            // backtest와 같은 규칙: 진입 시작 전에 본 첫 봉일 때만 시가로 믿는다.
            let entry_start = DayTimes::from(times).ok()?.entry_start;
            let buy = bars.first().filter(|b| b.time < entry_start)?.open * (1.0 + slippage_pct / 100.0);
            hold_to_close((record.plan.budget_krw as f64 / buy).floor(), buy, bars, times, fee_rate, slippage_pct)
        });
        InstrumentOutcome {
            regime,
            code: i.code.clone(),
            name: i.name.clone(),
            strategy_pnl_krw: sim.as_ref().map(|s| s.pnl),
            strategy_exit: sim.and_then(|s| s.exit).map(|e| exit_ko(e).to_string()),
            hold_pnl_krw: hold,
        }
    }).collect()
}

/// 오전 계획 유지 결과도 규칙 결과처럼 그날 종목에 지금 매핑의 전략을 쓴다.
#[allow(clippy::too_many_arguments)]
fn midday_review(record: &DayRecord, day_bars: &BTreeMap<String, Vec<Bar>>, index: &[Bar], mapping: &Mapping, risk: &RiskSettings, times: &Times, fee_rate: f64, slippage_pct: f64) -> Option<MiddayReview> {
    if !matches!(record.midday_outcome, Some(MiddayOutcome::Applied { .. })) {
        return None;
    }
    let kept = match (&record.plan.decision, &record.plan.instrument) {
        (Decision::Trade { regime, .. }, Some(i)) => {
            let morning = Instrument { strategy: mapped(mapping, *regime).strategy.clone(), ..i.clone() };
            day_bars.get(&i.code).filter(|b| !b.is_empty())
                .and_then(|bars| simulate(record, *regime, &morning, bars, index, risk, times, fee_rate, slippage_pct))
                .map(|s| s.pnl)
        }
        _ => Some(0.0),
    };
    Some(MiddayReview { morning_kept_pnl_krw: kept, actual_pnl_krw: record.realized_pnl_krw })
}

fn ops_issues(events: &[Event]) -> Vec<OpsIssue> {
    let mut issues: Vec<OpsIssue> = Vec::new();
    for e in events.iter().filter(|e| e.level != Level::Info) {
        let time = e.at.time();
        match issues.iter_mut().find(|i| i.level == e.level && i.service == e.service && i.message == e.message) {
            Some(i) => {
                i.count += 1;
                i.first = i.first.min(time);
                i.last = i.last.max(time);
            }
            None => issues.push(OpsIssue { level: e.level, service: e.service.clone(), message: e.message.clone(), count: 1, first: time, last: time }),
        }
    }
    issues.sort_by_key(|i| i.first);
    issues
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
    let mine = record.fills.iter().filter(|f| f.code == code);
    let entry = mine.clone().find(|f| f.side == Side::Buy)?;
    let exit_index = record.fills.iter().rposition(|f| f.code == code && f.side == Side::Sell && f.time >= entry.time);
    let exit = exit_index.map(|i| &record.fills[i]);
    Some(ActualTrade {
        entry_time: entry.time,
        entry_price: entry.price,
        exit_time: exit.map(|f| f.time),
        exit_price: exit.map(|f| f.price),
        return_pct: exit.map(|f| (f.price / entry.price - 1.0) * 100.0),
        exit_reason: exit_index.and_then(|i| record.exit_label(i)).map(str::to_owned),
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
    let force_close = DayTimes::from(times).map(|t| t.force_close).ok();
    let held = sim.fills.iter().find(|f| f.side == Side::Buy).zip(force_close).and_then(|(buy, close)| {
        let sell = bars.iter().rfind(|b| b.time <= close)?.close * (1.0 - slippage_pct / 100.0);
        Some((close, buy.qty.shares() * (sell - buy.price) - fee_rate * buy.qty.shares() * (buy.price + sell)))
    });
    if let Some((close, pnl_krw)) = held {
        rules.push(RuleResult { label: format!("{}까지 보유", close.format("%H:%M")), pnl_krw, exit_reason: None });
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

    #[test]
    fn load_notes_reads_new_format_without_buy_sell_reason() {
        let root = tempfile::tempdir().unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        let d = root.path().join("retros").join(date.to_string()).join("live");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("m.json"), r#"{"model":"m","written_at":"2026-12-08T16:00:00+09:00","summary":"s","judgment_review":"정오 횡보 판단이 틀림","causes":[{"stage":"판단","text":"정오 재계획"}],"suggestions":["[관찰] x"]}"#).unwrap();
        let notes = load_notes(root.path(), TradingMode::Live, date);
        assert_eq!(notes.iter().map(|n| (n.judgment_review.as_str(), n.causes.len())).collect::<Vec<_>>(), [("정오 횡보 판단이 틀림", 1)]);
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
            plan: DayPlan { date, decision, instrument, budget_krw: 1_000_000, fractional: false },
            fills,
            carry_fill_costs: BTreeMap::new(),
            exit_reasons: BTreeMap::new(),
            buy_failures: vec![],
            replan_index: None,
            exit_reason: None,
            realized_pnl_krw: 200.0,
            carryover_pnl_krw: 0.0,
            overnight_pnl_krw: 0.0,
            overnight: None,
            index_open: None,
            index_close: None,
            actual_regime: None,
            carryover: false,
            mode: Default::default(),
            midday_judgments: vec![],
            midday_outcome: None,
            midday_index: None,
            midday_actual_regime: None,
            replan_actual_regime: None,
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
        let day_bars = ["122630", "069500", "252670"].into_iter().map(|c| (c.to_string(), bars.to_vec())).collect();
        compute(crate::config::Market::Kr, rec, &day_bars, bars, &[], &s.mapping, &s.risk, &s.times, 0.001, 0.0)
    }

    fn seg(r: Retro) -> Segment {
        r.segments.into_iter().next().expect("회고 구간")
    }

    /// 09:00 10,000원에서 1분마다 1원씩 오른다.
    fn rising() -> Vec<Bar> {
        (9 * 60..=15 * 60 + 30)
            .map(|m| {
                let p = 10_000.0 + (m - 9 * 60) as f64;
                Bar { time: NaiveTime::from_hms_opt(m / 60, m % 60, 0).unwrap(), open: p, high: p, low: p, close: p, volume: 1 }
            })
            .collect()
    }

    #[test]
    fn instruments_cover_all_three_mappings() {
        let r = run(&record(trade(), Some(inst()), vec![]), &rising());
        assert_eq!(r.instruments.iter().map(|o| (o.regime, o.code.as_str())).collect::<Vec<_>>(), [(Regime::Up, "122630"), (Regime::Down, "252670"), (Regime::Sideways, "069500")]);
        // 100주를 10,000원에 사서 15:15 10,375원에 판다: 37,500 - 수수료 0.1% × 100 × 20,375
        assert_eq!(r.instruments[0].hold_pnl_krw, Some(35_462.5));
        assert!(r.instruments[0].strategy_pnl_krw.is_some());
    }

    #[test]
    fn instrument_without_bars_has_no_result() {
        let s = Settings::default();
        let day_bars = BTreeMap::from([("122630".to_string(), rising())]);
        let r = compute(crate::config::Market::Kr, &record(trade(), Some(inst()), vec![]), &day_bars, &rising(), &[], &s.mapping, &s.risk, &s.times, 0.001, 0.0);
        let down = r.instruments.iter().find(|o| o.regime == Regime::Down).expect("분봉이 없어도 종목은 나온다");
        assert_eq!((down.strategy_pnl_krw, down.hold_pnl_krw), (None, None));
    }

    #[test]
    fn no_open_hold_when_bars_start_after_entry() {
        let late: Vec<Bar> = rising().into_iter().filter(|b| b.time >= t("10:30")).collect();
        let r = run(&record(trade(), Some(inst()), vec![]), &late);
        assert_eq!(r.instruments[0].hold_pnl_krw, None, "10:30 가격을 시가로 쓰지 않는다");
    }

    fn applied_sideways() -> MiddayOutcome {
        let sideways = Settings::default().mapping.sideways;
        MiddayOutcome::Applied { decision: Decision::Trade { regime: Regime::Sideways, share: 1.0, voters: vec![] }, instrument: Some(sideways) }
    }

    #[test]
    fn midday_review_compares_kept_morning_with_actual() {
        let mut rec = record(trade(), Some(inst()), vec![]);
        rec.midday_outcome = Some(applied_sideways());
        let m = run(&rec, &rising()).midday.expect("정오에 계획을 바꾼 날");
        assert_eq!(m.actual_pnl_krw, 200.0);
        assert!(m.morning_kept_pnl_krw.is_some_and(|p| p > 0.0), "{m:?}");
    }

    #[test]
    fn no_midday_review_when_morning_kept() {
        let mut rec = record(trade(), Some(inst()), vec![]);
        rec.midday_outcome = Some(MiddayOutcome::KeptMorning { reason: "같은 장 유형".into(), vote: None });
        assert_eq!(run(&rec, &rising()).midday, None);
    }

    #[test]
    fn shadow_compares_entry_to_liquidation_separately_from_score() {
        let mut rec = record(trade(), Some(inst()), vec![]);
        rec.midday_index = Some(9900.0);
        rec.replan_index = Some(10000.0);
        rec.midday_outcome = Some(applied_sideways());
        let v = serde_json::to_value(run(&rec, &rising())).unwrap();
        assert_eq!(v["shadow"][1]["execution_return_pct"], 3.75);
        assert_eq!(v["shadow"][1]["score_index"], 9900.0);
        let v = serde_json::to_value(run(&rec, &[])).unwrap();
        assert!(v["shadow"][1]["execution_return_pct"].is_null());
    }

    #[test]
    fn shadow_separates_vote_probability_and_model_pnl() {
        let mut rec = record(trade(), Some(inst()), vec![]);
        for model in ["a", "b"] {
            let mut j = crate::journal::tests::judgment(rec.date, model, Regime::Up);
            j.forecast = Some(crate::judgment::Forecast {
                model_version: model.into(), prompt_version: "test".into(), inputs: vec![],
                p_up: 0.40, p_down: 0.39, p_sideways: 0.21,
            });
            rec.judgments.push(j);
        }
        let v = serde_json::to_value(run(&rec, &rising())).unwrap();
        let am = &v["shadow"][0];
        assert_eq!(am["vote_share"], 1.0);
        assert_eq!(am["probability"], 0.4);
        assert_eq!(am["filtered_pnl"], 0.0);
        assert!(am["models"][0]["pnl"].as_f64().is_some_and(|x| x > 0.0));
        assert_eq!(am["models"][0]["contribution"], 0.0);
        assert!(am["one_x_pnl"].is_number());
        assert_eq!(am["two_x_pnl"], am["baseline"]);
    }

    #[test]
    fn shadow_afternoon_compares_rest_single_and_timed_exit_without_morning_trades() {
        let mut rec = record(trade(), Some(inst()), vec![]);
        rec.midday_outcome = Some(applied_sideways());
        let mut bars = rising();
        for (i, b) in bars.iter_mut().enumerate() {
            let p = if i <= 230 { 10000.0 } else if i < 310 { 9950.0 } else { 10030.0 };
            b.open = p;
            b.close = p;
        }
        let v = serde_json::to_value(run(&rec, &bars)).unwrap();
        let pm = &v["shadow"][1];
        assert_eq!(pm["rest_pnl"], 0.0);
        assert!(pm["single_pnl"].as_f64().is_some_and(|v| v > 0.0));
        assert!(pm["timed_pnl"].as_f64().is_some_and(|v| v < 0.0));
        assert!(pm["probability"].is_null());
        bars.remove(250);
        let v = serde_json::to_value(run(&rec, &bars)).unwrap();
        assert!(v["shadow"][1]["single_pnl"].is_null());
    }

    #[test]
    fn scoring_marks_each_model_against_actual() {
        let j = |m: &str, r| crate::journal::tests::judgment(NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(), m, r);
        let mut rec = record(Decision::Trade { regime: Regime::Down, share: 0.6, voters: vec![] }, Some(inst()), vec![]);
        rec.judgments = vec![j("a", Regime::Up), j("b", Regime::Down)];
        rec.midday_judgments = vec![j("c", Regime::Sideways)];
        rec.midday_outcome = Some(applied_sideways());
        (rec.actual_regime, rec.midday_actual_regime) = (Some(Regime::Down), Some(Regime::Down));
        let s = run(&rec, &[]).scoring;
        assert_eq!(s.morning.iter().map(|p| (p.model.as_str(), p.hit)).collect::<Vec<_>>(), [("a", Some(false)), ("b", Some(true))]);
        assert_eq!((s.morning_decision, s.actual), (Some(Regime::Down), Some(Regime::Down)));
        assert_eq!((s.midday[0].hit, s.midday_decision, s.midday_actual), (Some(false), Some(Regime::Sideways), Some(Regime::Down)));
        assert_eq!((s.midday[0].replan_hit, s.morning[0].replan_hit, s.replan_actual), (None, None, None), "재계획 방향이 없으면 비운다");
        rec.replan_actual_regime = Some(Regime::Sideways);
        let s = run(&rec, &[]).scoring;
        assert_eq!((s.midday[0].replan_hit, s.morning[0].replan_hit, s.replan_actual), (Some(true), None, Some(Regime::Sideways)));
        assert_eq!(s.midday_outcome.as_deref(), Some("재계획 횡보"));
    }

    #[test]
    fn scoring_labels_refused_midday() {
        let mut rec = record(trade(), Some(inst()), vec![]);
        rec.midday_outcome = Some(MiddayOutcome::Refused { reason: "일일 손실 한도".into() });
        assert_eq!(run(&rec, &[]).scoring.midday_outcome.as_deref(), Some("재계획 거부(일일 손실 한도)"));
    }

    #[test]
    fn scoring_without_actual_has_no_hits() {
        let mut rec = record(trade(), Some(inst()), vec![]);
        rec.judgments = vec![crate::journal::tests::judgment(NaiveDate::from_ymd_opt(2026, 1, 2).unwrap(), "a", Regime::Up)];
        assert_eq!(run(&rec, &[]).scoring.morning.iter().map(|p| p.hit).collect::<Vec<_>>(), [None]);
    }

    #[test]
    fn mode_summary_counts_fills_and_groups_order_failures() {
        let fills = vec![fill(Side::Buy, 100.0, "09:20"), fill(Side::Sell, 102.0, "10:00"), fill(Side::Buy, 101.0, "13:00")];
        let mut rec = record(Decision::Trade { regime: Regime::Down, share: 0.6, voters: vec![] }, Some(inst()), fills);
        rec.mode = TradingMode::Live;
        rec.midday_outcome = Some(applied_sideways());
        rec.exit_reason = Some(crate::risk::ExitReason::UserStop);
        let fail = |code: &str| event("12:52", Level::Error, &format!("주문 실패 Buy {{ code: \"069500\", qty: 1 }}: TTTC0012U HTTP 200 OK: KIS {code} 사유"));
        let wrapped = event("12:53", Level::Error, "주문 실패 Buy { code: \"069500\", qty: 1 }: KIS TTTC0012U /uapi/order: KIS APBK0952 사유");
        let unknown = event("12:54", Level::Error, "주문 결과 불명 Buy { code: \"069500\", qty: 1 }: timeout");
        let events = [fail("APBK0952"), fail("APBK0952"), wrapped, fail("APBK1497"), unknown, event("13:00", Level::Error, "분봉 조회 실패")];
        let m = mode_summary(&rec, &events);
        assert_eq!((m.mode, m.morning.as_str(), m.midday.as_deref()), (TradingMode::Live, "하락 → 122630", Some("재계획 횡보")));
        assert_eq!((m.buys, m.sells, m.realized_pnl_krw), (2, 1, 200.0));
        assert_eq!((m.order_failures, m.top_failure.as_deref(), m.exit.as_deref()), (5, Some("APBK0952 3"), Some("사용자 중지")), "결과 불명도 세고 마지막 KIS 뒤 코드를 읽는다");
    }

    #[test]
    fn mode_summary_of_quiet_rest_day() {
        let m = mode_summary(&record(Decision::Rest { reason: RestReason::NoJudgments }, None, vec![]), &[]);
        assert_eq!((m.morning.as_str(), m.midday, m.order_failures, m.top_failure), ("쉼", None, 0, None));
    }

    fn event(time: &str, level: Level, message: &str) -> Event {
        Event { at: DateTime::parse_from_rfc3339(&format!("2026-01-02T{time}:00+09:00")).unwrap(), level, service: "Order Worker".into(), message: message.into(), detail: None }
    }

    #[test]
    fn ops_issues_group_warnings_and_errors_by_message() {
        // 이벤트 조회는 최신순으로 돌려준다.
        let events = [
            event("12:54", Level::Error, "주문 실패"),
            event("12:53", Level::Info, "알림"),
            event("12:53", Level::Error, "주문 실패"),
            event("12:52", Level::Error, "주문 실패"),
            event("10:00", Level::Warn, "분봉 조회 실패"),
        ];
        let s = Settings::default();
        let r = compute(crate::config::Market::Kr, &record(trade(), Some(inst()), vec![]), &BTreeMap::new(), &[], &events, &s.mapping, &s.risk, &s.times, 0.001, 0.0);
        assert_eq!(
            r.issues.iter().map(|i| (i.message.as_str(), i.count, i.first, i.last)).collect::<Vec<_>>(),
            [("분봉 조회 실패", 1, t("10:00"), t("10:00")), ("주문 실패", 3, t("12:52"), t("12:54"))],
            "정보 이벤트는 빼고 처음 나온 순서로 묶는다"
        );
    }

    fn fill(side: Side, price: f64, time: &str) -> Fill {
        Fill { side, code: "122630".into(), qty: 10.into(), price, time: t(time) }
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
        let best = seg(run(&record(trade(), Some(inst()), vec![]), &bars)).best.unwrap();
        assert_eq!((best.buy_price, best.sell_price, best.sell_time), (99.0, 103.0, t("09:05")));
        assert!((best.return_pct - 4.04).abs() < 0.01, "{}", best.return_pct);
    }

    #[test]
    fn falling_day_has_no_best() {
        let bars = [bar("09:01", 100.0, 100.0, 99.0, 99.0), bar("09:02", 98.0, 98.0, 97.0, 97.0), bar("09:03", 96.0, 96.0, 95.0, 95.0)];
        assert_eq!(seg(run(&record(trade(), Some(inst()), vec![]), &bars)).best, None);
    }

    #[test]
    fn no_bars_no_best() {
        let r = seg(run(&record(trade(), Some(inst()), vec![]), &[]));
        assert_eq!((r.best, r.actual), (None, None));
    }

    #[test]
    fn rest_day_has_no_instrument() {
        let bars = [bar("09:01", 100.0, 101.0, 99.0, 100.0)];
        let r = run(&record(Decision::Rest { reason: RestReason::NoJudgments }, None, vec![]), &bars);
        assert!(r.segments.is_empty());
    }

    #[test]
    fn actual_and_missed_from_fills() {
        // best: 100 -> 104 = 4%, 실제: 100 -> 102 = 2%
        let bars = [bar("09:01", 100.0, 100.0, 100.0, 100.0), bar("09:30", 104.0, 104.0, 104.0, 104.0)];
        let fills = vec![fill(Side::Buy, 100.0, "09:20"), fill(Side::Sell, 102.0, "10:00")];
        let r = seg(run(&record(trade(), Some(inst()), fills), &bars));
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
        let fills = vec![Fill { side: Side::Buy, code: up.code.clone(), qty: 10.into(), price: 100.0, time: t("13:05") }, Fill { side: Side::Sell, code: up.code.clone(), qty: 10.into(), price: 102.0, time: t("13:20") }];
        let mut rec = record(Decision::Rest { reason: RestReason::NoJudgments }, None, fills);
        rec.midday_outcome = Some(serde_json::from_value(serde_json::json!({ "Applied": { "decision": trade() } })).unwrap());
        let r = seg(run(&rec, &bars));
        assert_eq!((r.code, r.regime), (up.code, Regime::Up));
        assert!(r.actual.is_some());

        rec.fills.clear();
        assert!(run(&rec, &[]).segments.is_empty());
    }

    fn applied_up() -> MiddayOutcome {
        MiddayOutcome::Applied { decision: trade(), instrument: Some(Settings::default().mapping.up) }
    }

    #[test]
    fn midday_switch_splits_retro_at_midday_plan() {
        let down = Settings::default().mapping.down;
        let f = |side, code: &str, time| Fill { side, code: code.into(), qty: 10.into(), price: 100.0, time: t(time) };
        let fills = vec![f(Side::Buy, "252670", "09:06"), f(Side::Sell, "252670", "12:50"), f(Side::Buy, "122630", "12:52"), f(Side::Sell, "122630", "15:15")];
        let mut rec = record(Decision::Trade { regime: Regime::Down, share: 1.0, voters: vec![] }, Some(down), fills);
        rec.midday_outcome = Some(applied_up());
        let r = run(&rec, &rising());
        #[allow(clippy::type_complexity)]
        fn view(s: &Segment) -> (Option<&str>, &str, NaiveTime, NaiveTime, NaiveTime, NaiveTime, Vec<&str>, Vec<&str>) {
            let best = s.best.as_ref().unwrap();
            (s.label.as_deref(), s.code.as_str(), s.bars.first().unwrap().time, s.bars.last().unwrap().time, best.buy_time, best.sell_time,
             s.fills.iter().map(|f| f.code.as_str()).collect::<Vec<_>>(), s.rules.iter().map(|r| r.label.as_str()).collect::<Vec<_>>())
        }
        assert_eq!(r.segments.iter().map(view).collect::<Vec<_>>(), [
            (Some("오전"), "252670", t("09:00"), t("12:49"), t("09:00"), t("12:49"), vec!["252670", "252670"], vec!["현재 규칙", "12:50까지 보유"]),
            (Some("오후"), "122630", t("12:50"), t("15:30"), t("12:50"), t("15:30"), vec!["122630", "122630"], vec!["현재 규칙", "15:15까지 보유"]),
        ]);
    }

    #[test]
    fn midday_trade_after_morning_rest_is_afternoon_only() {
        let mut rec = record(Decision::Rest { reason: RestReason::NoJudgments }, None, vec![]);
        rec.midday_outcome = Some(applied_up());
        let r = seg(run(&rec, &rising()));
        assert_eq!((r.label.as_deref(), r.bars[0].time, r.best.map(|b| b.buy_time)), (Some("오후"), t("12:50"), Some(t("12:50"))));
    }

    #[test]
    fn midday_applied_same_instrument_keeps_whole_day() {
        let mut rec = record(trade(), Some(inst()), vec![]);
        rec.midday_outcome = Some(applied_up());
        let r = run(&rec, &rising());
        assert_eq!(r.segments.iter().map(|s| (s.label.clone(), s.bars[0].time)).collect::<Vec<_>>(), [(None, t("09:00"))]);
    }

    #[test]
    fn fills_filtered_to_instrument() {
        let mut fills = vec![fill(Side::Buy, 100.0, "09:20")];
        fills.insert(0, Fill { side: Side::Sell, code: "252670".into(), qty: 5.into(), price: 50.0, time: t("09:01") });
        let r = seg(run(&record(trade(), Some(inst()), fills), &[]));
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
        let r = seg(run(&record(trade(), Some(inst()), vec![]), &bars));
        assert_eq!(r.rules[0].label, "현재 규칙");
        assert_eq!(r.rules[1].label, "15:15까지 보유");
        assert!(r.rules[1].pnl_krw > 0.0, "{}", r.rules[1].pnl_krw);
    }

    #[test]
    fn hold_rule_label_uses_force_close_time() {
        let s = Settings::default();
        let times = crate::config::Times { force_close: "15:00".into(), ..s.times.clone() };
        let day_bars = BTreeMap::from([("122630".to_string(), rising())]);
        let r = seg(compute(crate::config::Market::Kr, &record(trade(), Some(inst()), vec![]), &day_bars, &rising(), &[], &s.mapping, &s.risk, &times, 0.001, 0.0));
        assert_eq!(r.rules[1].label, "15:00까지 보유");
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
        let r = seg(run(&record(trade(), Some(recorded), vec![]), &bars));
        assert_eq!(r.code, "122630");
        assert_eq!(r.rules.len(), 2, "현재 매핑의 OpenEntry로 매수해야 보유 결과가 생긴다");
    }
}
