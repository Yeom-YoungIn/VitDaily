use chrono::NaiveDate;
use serde::Serialize;

use crate::journal::{to_scored, to_scored_midday, DayRecord};
use crate::judgment::Regime;
use crate::scoring::{rolling_scores, ModelScore, ScoredDay};
use crate::vote::Decision;

/// 판단 확신도 구간의 하한. 실제 판단이 0.4 안팎에 몰려 있어 그 주변을 0.1 간격으로 나눈다.
const BUCKETS: [(&str, f64); 4] = [("<0.4", f64::NEG_INFINITY), ("0.4–0.5", 0.4), ("0.5–0.6", 0.5), ("≥0.6", 0.6)];

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Hits {
    pub hits: u32,
    pub total: u32,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct ConfidenceBucket {
    pub label: &'static str,
    pub hits: u32,
    pub total: u32,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct AccuracyDay {
    pub date: NaiveDate,
    pub picks: Vec<(String, Regime)>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sideways_rest: bool,
    /// 유효한 오전 예측
    pub decision: Option<Regime>,
    pub actual: Regime,
    pub midday_picks: Vec<(String, Regime)>,
    pub midday_actual: Option<Regime>,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct AccuracyReport {
    pub window: usize,
    pub scored_days: usize,
    pub unscored_days: usize,
    /// 채점된 유효 예측의 적중. 횡보 판단으로 쉰 날도 예측에 포함한다.
    pub ensemble: Hits,
    pub rest_days: usize,
    pub morning: Vec<ModelScore>,
    pub morning_recent: Vec<ModelScore>,
    pub midday: Vec<ModelScore>,
    pub midday_recent: Vec<ModelScore>,
    pub confidence: Vec<ConfidenceBucket>,
    /// 최신 날짜가 앞
    pub days: Vec<AccuracyDay>,
}

/// 오전·정오 파일의 모델 id 가 대소문자만 다르게 적히므로 소문자로만 맞춘다.
fn lowercase_ids(mut days: Vec<ScoredDay>) -> Vec<ScoredDay> {
    for (id, _) in days.iter_mut().flat_map(|d| &mut d.picks) {
        *id = id.to_lowercase();
    }
    days
}

pub fn report(records: &[DayRecord], window: usize) -> AccuracyReport {
    let morning = lowercase_ids(to_scored(records));
    let midday = lowercase_ids(to_scored_midday(records));
    let mut ensemble = Hits::default();
    let mut rest_days = 0;
    let mut confidence = BUCKETS.map(|(label, _)| ConfidenceBucket { label, hits: 0, total: 0 });
    let mut days = Vec::new();
    // to_scored 는 actual_regime 이 있는 기록만 순서대로 남기므로 같은 필터로 짝을 맞춘다.
    for (r, scored) in records.iter().filter(|r| r.actual_regime.is_some()).zip(&morning) {
        let decision = r.plan.decision.prediction();
        if matches!(r.plan.decision, Decision::Rest { .. }) {
            rest_days += 1;
        }
        if let Some(regime) = decision {
            ensemble.total += 1;
            ensemble.hits += u32::from(regime == scored.actual);
        }
        for j in &r.judgments {
            if let (Some(pick), Some(c)) = (j.regime, j.confidence) {
                let bucket = &mut confidence[BUCKETS.iter().rposition(|(_, low)| c >= *low).unwrap_or(0)];
                bucket.total += 1;
                bucket.hits += u32::from(pick == scored.actual);
            }
        }
        let noon = midday.iter().find(|m| m.date == r.date);
        days.push(AccuracyDay {
            date: r.date,
            sideways_rest: r.plan.decision.rested_instrument().is_some(),
            picks: scored.picks.clone(),
            decision,
            actual: scored.actual,
            midday_picks: noon.map(|m| m.picks.clone()).unwrap_or_default(),
            midday_actual: noon.map(|m| m.actual),
        });
    }
    days.sort_by_key(|d| std::cmp::Reverse(d.date));
    AccuracyReport {
        window,
        scored_days: morning.len(),
        unscored_days: records.len() - morning.len(),
        ensemble,
        rest_days,
        morning: rolling_scores(&morning, usize::MAX),
        morning_recent: rolling_scores(&morning, window),
        midday: rolling_scores(&midday, usize::MAX),
        midday_recent: rolling_scores(&midday, window),
        confidence: confidence.into(),
        days,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::tests::{judgment, record};
    use crate::vote::{Decision, RestReason};

    fn d(n: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, n).unwrap()
    }

    #[test]
    fn report_scores_scored_days_and_excludes_rest_from_ensemble() {
        let hit = record(d(1), Some(Regime::Up), vec![judgment(d(1), "Codex-Sol", Regime::Up)]);
        let mut miss = record(d(2), Some(Regime::Down), vec![judgment(d(2), "codex-sol", Regime::Up)]);
        miss.midday_judgments = vec![judgment(d(2), "claude-opus-high", Regime::Down)];
        miss.midday_actual_regime = Some(Regime::Down);
        let mut rest = record(d(3), Some(Regime::Up), vec![judgment(d(3), "claude-opus", Regime::Up)]);
        rest.plan.decision = Decision::Rest { reason: RestReason::LowShare { share: 0.5 } };
        let unscored = record(d(4), None, vec![judgment(d(4), "codex-sol", Regime::Up)]);

        let r = report(&[hit, miss, rest, unscored], 2);
        assert_eq!((r.scored_days, r.unscored_days, r.rest_days), (3, 1, 1));
        assert_eq!(r.ensemble, Hits { hits: 1, total: 2 });
        let ids = |s: &[ModelScore]| s.iter().map(|m| (m.model_id.clone(), m.hits, m.total)).collect::<Vec<_>>();
        // 대소문자만 다른 id 는 합치고, 접미사가 다른 id 는 따로 둔다.
        assert_eq!(ids(&r.morning), [("claude-opus".into(), 1, 1), ("codex-sol".into(), 1, 2)]);
        assert_eq!(ids(&r.morning_recent), [("claude-opus".into(), 1, 1), ("codex-sol".into(), 0, 1)]);
        assert_eq!(ids(&r.midday), [("claude-opus-high".into(), 1, 1)]);
        assert_eq!(r.days.iter().map(|day| (day.date, day.decision)).collect::<Vec<_>>(), [(d(3), None), (d(2), Some(Regime::Up)), (d(1), Some(Regime::Up))]);
        assert_eq!(r.days[1].midday_actual, Some(Regime::Down));
    }

    #[test]
    fn confidence_buckets_are_half_open_and_skip_missing_confidence() {
        let mut low = judgment(d(1), "a", Regime::Up);
        low.confidence = Some(0.39);
        let mut edge = judgment(d(1), "b", Regime::Down);
        edge.confidence = Some(0.4);
        let mut none = judgment(d(1), "c", Regime::Up);
        none.confidence = None;
        let r = report(&[record(d(1), Some(Regime::Up), vec![low, edge, none])], 20);
        let buckets = r.confidence.iter().map(|b| (b.label, b.hits, b.total)).collect::<Vec<_>>();
        assert_eq!(buckets, [("<0.4", 1, 1), ("0.4–0.5", 0, 1), ("0.5–0.6", 0, 0), ("≥0.6", 0, 0)]);
    }
}
