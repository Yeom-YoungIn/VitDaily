use crate::quantity::Quantity;
use std::collections::BTreeMap;
use std::path::Path;

use chrono::{DateTime, FixedOffset, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::config::ContextSettings;
use crate::journal::{to_scored, to_scored_midday, DayRecord};
use crate::broker::Fill;
use crate::judgment::{Indicators, Judgment, Regime};
use crate::risk::ExitReason;
use crate::scoring::rolling_scores;
use crate::storage::write_json_atomic;
use crate::vote::{Decision, RestReason};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecentDay {
    pub date: NaiveDate,
    pub decision_label: String,
    pub actual_regime: Option<Regime>,
    pub pnl_pct: f64,
    pub picks: BTreeMap<String, Regime>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryRow {
    pub date: NaiveDate,
    pub indicators: Indicators,
    pub actual_regime: Regime,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelStat {
    pub model_id: String,
    pub accuracy: f64,
    pub total: u32,
    /// 장 유형 → (적중, 전체)
    pub by_regime: BTreeMap<Regime, (u32, u32)>,
    /// 정오 판단 적중률(12:50 지수 대비 종가). 정오 기록이 없으면 None.
    #[serde(default)]
    pub midday_accuracy: Option<f64>,
    #[serde(default)]
    pub midday_total: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContextFile {
    pub schema_version: u32,
    pub generated_at: DateTime<FixedOffset>,
    pub recent_days: Vec<RecentDay>,
    pub history_table: Vec<HistoryRow>,
    pub model_stats: Vec<ModelStat>,
}

pub fn build(history: &[DayRecord], s: &ContextSettings, window: usize, now: DateTime<FixedOffset>) -> ContextFile {
    let mut days: Vec<&DayRecord> = history.iter().collect();
    days.sort_by_key(|d| d.date);

    // 휴장일 기록은 일지에만 남기고 최근 일자에는 넣지 않는다.
    let open_days: Vec<&DayRecord> = days
        .iter()
        .copied()
        .filter(|d| !matches!(d.plan.decision, Decision::Rest { reason: RestReason::NotTradingDay }))
        .collect();
    let recent_days = open_days[open_days.len().saturating_sub(s.recent_days)..]
        .iter()
        .map(|d| RecentDay {
            date: d.date,
            decision_label: decision_label(&d.plan.decision),
            actual_regime: d.actual_regime,
            pnl_pct: if d.plan.budget_krw == 0 { 0.0 } else { d.realized_pnl_krw / d.plan.budget_krw as f64 * 100.0 },
            picks: d.judgments.iter().filter_map(|j| Some((j.model_id.clone(), j.regime?))).collect(),
        })
        .collect();

    let rows: Vec<HistoryRow> = days
        .iter()
        .filter_map(|d| {
            Some(HistoryRow { date: d.date, indicators: d.judgments.first()?.indicators.clone(), actual_regime: d.actual_regime? })
        })
        .collect();
    let history_table = rows[rows.len().saturating_sub(s.history_days)..].to_vec();

    let mut scored = to_scored(history);
    scored.sort_by_key(|d| d.date);
    let midday = rolling_scores(&to_scored_midday(history), window);
    let model_stats = rolling_scores(&scored, window)
        .into_iter()
        .map(|m| {
            let mut by_regime: BTreeMap<Regime, (u32, u32)> = BTreeMap::new();
            for d in &scored[scored.len().saturating_sub(window)..] {
                if let Some((_, pick)) = d.picks.iter().find(|(id, _)| *id == m.model_id) {
                    let e = by_regime.entry(d.actual).or_default();
                    e.1 += 1;
                    e.0 += u32::from(*pick == d.actual);
                }
            }
            let noon = midday.iter().find(|n| n.model_id == m.model_id);
            ModelStat {
                midday_accuracy: noon.map(|n| n.accuracy),
                midday_total: noon.map_or(0, |n| n.total),
                model_id: m.model_id,
                accuracy: m.accuracy,
                total: m.total,
                by_regime,
            }
        })
        .collect();

    ContextFile { schema_version: 1, generated_at: now, recent_days, history_table, model_stats }
}

pub fn decision_label(d: &Decision) -> String {
    match d {
        Decision::Trade { regime: Regime::Up, .. } => "상승 거래".into(),
        Decision::Trade { regime: Regime::Down, .. } => "하락 거래".into(),
        Decision::Trade { regime: Regime::Sideways, .. } => "횡보 거래".into(),
        Decision::Rest { reason: RestReason::SidewaysVote { .. } } => "횡보 판단으로 쉼".into(),
        Decision::Rest { reason } => format!("쉼({reason:?})"),
    }
}

pub fn write_latest(dir: &Path, c: &ContextFile) -> anyhow::Result<()> {
    write_json_atomic(&dir.join("context").join("latest.json"), c)
}

/// 15:30 회고 모델에게 주는 그날 결과와 판단.
#[derive(Debug, Serialize)]
pub struct RetroContext {
    pub mode: crate::config::TradingMode,
    pub retro: crate::retro::Retro,
    pub index_bars: Vec<crate::strategy::Bar>,
    pub judgments: Vec<Judgment>,
    pub midday_judgments: Vec<Judgment>,
    /// 시가→종가, 정오→종가로 채점한 실제 장 유형
    pub actual_regime: Option<crate::judgment::Regime>,
    pub midday_actual_regime: Option<crate::judgment::Regime>,
    pub written_at: DateTime<FixedOffset>,
}

/// 모의·실전이 같은 날 둘 다 돌 수 있어 모드별 파일에 쓴다.
pub fn write_retro(dir: &Path, c: &RetroContext) -> anyhow::Result<()> {
    write_json_atomic(&dir.join("context").join("retro").join(format!("{}.json", crate::storage::mode_dir(c.mode))), c)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MorningSummary {
    pub decision_label: String,
    pub judgments: Vec<Judgment>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PositionView {
    pub code: String,
    pub qty: Quantity,
    pub avg_price: f64,
    pub unrealized_pct: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarketNow {
    pub index: Option<f64>,
    pub index_vs_open_pct: Option<f64>,
    pub instrument_code: Option<String>,
    pub instrument_price: Option<f64>,
    pub instrument_vs_open_pct: Option<f64>,
}

/// 정오 재판단 모델에게 주는 오전 결과와 장중 상황.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MiddayContext {
    pub schema_version: u32,
    pub date: NaiveDate,
    pub generated_at: DateTime<FixedOffset>,
    pub morning: MorningSummary,
    pub position: Option<PositionView>,
    pub fills: Vec<Fill>,
    pub realized_pnl_krw: f64,
    pub entries_used: u32,
    pub ended: Option<ExitReason>,
    pub market_now: MarketNow,
}

pub fn write_midday(dir: &Path, c: &MiddayContext) -> anyhow::Result<()> {
    write_json_atomic(&dir.join("context").join("midday.json"), c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::tests::{judgment, record};

    fn now() -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339("2026-06-01T16:00:00+09:00").unwrap()
    }

    #[test]
    fn midday_context_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let c = MiddayContext {
            schema_version: 1,
            date: NaiveDate::from_ymd_opt(2026, 12, 2).unwrap(),
            generated_at: DateTime::parse_from_rfc3339("2026-12-02T12:00:00+09:00").unwrap(),
            morning: MorningSummary { decision_label: "상승 거래".into(), judgments: vec![] },
            position: Some(PositionView { code: "122630".into(), qty: 10.into(), avg_price: 1000.0, unrealized_pct: None }),
            fills: vec![],
            realized_pnl_krw: -1500.0,
            entries_used: 1,
            ended: Some(ExitReason::PerTradeStop),
            market_now: MarketNow { index: Some(350.1), index_vs_open_pct: None, instrument_code: None, instrument_price: None, instrument_vs_open_pct: Some(-0.4) },
        };
        write_midday(dir.path(), &c).unwrap();
        let back: MiddayContext = crate::storage::read_json(&dir.path().join("context/midday.json")).unwrap().unwrap();
        assert_eq!(back, c);
    }

    #[test]
    fn context_limits_recent_and_history() {
        let start = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        // 70일, 실제 장은 짝수 일째 Up / 홀수 일째 Down, 모델 A는 항상 Up 을 고른다.
        let days: Vec<DayRecord> = (0..70)
            .map(|i| {
                let date = start + chrono::Duration::days(i);
                let actual = if i % 2 == 0 { Regime::Up } else { Regime::Down };
                record(date, Some(actual), vec![judgment(date, "A", Regime::Up)])
            })
            .collect();
        let c = build(&days, &ContextSettings { recent_days: 10, history_days: 60 }, 20, now());
        assert_eq!(c.schema_version, 1);
        assert_eq!(c.recent_days.len(), 10);
        assert_eq!(c.history_table.len(), 60);
        assert_eq!(c.recent_days.last().unwrap().date, start + chrono::Duration::days(69));
        assert_eq!(c.recent_days[0].decision_label, "상승 거래");
        assert_eq!(c.recent_days[0].pnl_pct, 1.0);
        // 최근 20일(50..70)에서 짝수 10일이 Up
        let a = &c.model_stats[0];
        assert_eq!((a.total, a.accuracy), (20, 0.5));
        assert_eq!(a.by_regime[&Regime::Up], (10, 10));
        assert_eq!(a.by_regime[&Regime::Down], (0, 10));
    }

    #[test]
    fn history_skips_days_without_judgment_or_actual_and_rest_label() {
        let d = |n| NaiveDate::from_ymd_opt(2026, 1, n).unwrap();
        let mut rest = record(d(3), None, vec![judgment(d(3), "A", Regime::Up)]);
        rest.plan.decision = Decision::Rest { reason: crate::vote::RestReason::NoJudgments };
        rest.plan.budget_krw = 0;
        let mut closed = record(d(4), None, vec![]);
        closed.plan.decision = Decision::Rest { reason: crate::vote::RestReason::NotTradingDay };
        let days = vec![
            closed,
            record(d(1), Some(Regime::Up), vec![]),
            record(d(2), Some(Regime::Up), vec![judgment(d(2), "A", Regime::Up)]),
            rest,
        ];
        let c = build(&days, &ContextSettings { recent_days: 10, history_days: 60 }, 20, now());
        assert_eq!(c.history_table.iter().map(|h| h.date).collect::<Vec<_>>(), [d(2)]);
        assert_eq!(c.recent_days[2].decision_label, "쉼(NoJudgments)");
        assert_eq!(c.recent_days[2].pnl_pct, 0.0);
        assert!(c.recent_days[2].actual_regime.is_none());
        assert_eq!(c.recent_days.len(), 3, "휴장일 기록은 최근 일자에서 뺀다");
    }
}
