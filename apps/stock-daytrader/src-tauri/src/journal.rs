use std::path::Path;

use chrono::{NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};

use crate::broker::Fill;
use crate::config::TradingMode;
use crate::judgment::{Judgment, Regime};
use crate::risk::ExitReason;
use crate::scoring::ScoredDay;
use crate::session::DayPlan;
use crate::storage::{read_json, write_json_atomic};
use crate::vote::Decision;

/// 12:50 정오 재판단의 결과
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MiddayOutcome {
    Applied { decision: Decision },
    KeptMorning { reason: String },
    Refused { reason: String },
    Skipped { reason: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DayRecord {
    pub date: NaiveDate,
    pub judgments: Vec<Judgment>,
    pub plan: DayPlan,
    pub fills: Vec<Fill>,
    pub exit_reason: Option<ExitReason>,
    pub realized_pnl_krw: f64,
    /// 전날 이월 보유분 정리 손익. 오늘 실현손익과 따로 둔다.
    #[serde(default)]
    pub carryover_pnl_krw: f64,
    pub index_open: Option<f64>,
    pub index_close: Option<f64>,
    pub actual_regime: Option<Regime>,
    pub carryover: bool,
    /// 주문을 낸 계좌의 모드(예전 파일은 Paper)
    #[serde(default)]
    pub mode: TradingMode,
    #[serde(default)]
    pub midday_judgments: Vec<Judgment>,
    #[serde(default)]
    pub midday_outcome: Option<MiddayOutcome>,
    /// 12:50 KOSPI200. 없거나 0 이하면 None(정오 채점 생략).
    #[serde(default)]
    pub midday_index: Option<f64>,
    #[serde(default)]
    pub midday_actual_regime: Option<Regime>,
    #[serde(default)]
    pub manual_resumes: Vec<NaiveTime>,
}

/// 날짜당 파일 하나. 같은 날짜를 다시 저장하면 덮어쓴다.
pub fn save_day(dir: &Path, r: &DayRecord) -> anyhow::Result<()> {
    write_json_atomic(&dir.join("journal").join(format!("{}.json", r.date)), r)
}

pub fn load_all(dir: &Path) -> anyhow::Result<Vec<DayRecord>> {
    let day_dir = dir.join("journal");
    let mut paths: Vec<_> = match std::fs::read_dir(&day_dir) {
        Ok(rd) => rd.collect::<Result<Vec<_>, _>>()?.into_iter().map(|e| e.path()).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    paths.retain(|p| p.extension().is_some_and(|x| x == "json"));
    let mut out = Vec::new();
    for p in paths {
        out.extend(read_json::<DayRecord>(&p)?);
    }
    out.sort_by_key(|r| r.date);
    Ok(out)
}

/// 판단이 유효한(regime 있는) 모델만 picks 에 넣는다.
pub fn to_scored(r: &[DayRecord]) -> Vec<ScoredDay> {
    r.iter().filter_map(|d| Some(scored(d.date, d.actual_regime?, &d.judgments))).collect()
}

/// 정오 채점: 12:50 지수 대비 종가로 정오 판단만 매긴다.
pub fn to_scored_midday(r: &[DayRecord]) -> Vec<ScoredDay> {
    r.iter().filter_map(|d| Some(scored(d.date, d.midday_actual_regime?, &d.midday_judgments))).collect()
}

fn scored(date: NaiveDate, actual: Regime, judgments: &[Judgment]) -> ScoredDay {
    ScoredDay { date, actual, picks: judgments.iter().filter_map(|j| Some((j.model_id.clone(), j.regime?))).collect() }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::judgment::{Indicators, JudgmentStatus};
    use chrono::{DateTime, FixedOffset};

    pub fn judgment(date: NaiveDate, model: &str, regime: Regime) -> Judgment {
        Judgment {
            schema_version: 1,
            date,
            model_id: model.into(),
            status: JudgmentStatus::Ok,
            regime: Some(regime),
            confidence: Some(0.7),
            reasons: vec![],
            indicators: Indicators {
                sp500_pct: Some(1.0),
                nasdaq_pct: None,
                dow_pct: None,
                sox_pct: None,
                us_futures_pct: None,
                usdkrw: None,
                usdkrw_change_pct: None,
                kospi200_prev_pct: None,
                foreign_net_buy_krw_bn: None,
            },
            events_today: vec![],
            sources: vec![],
            written_at: DateTime::<FixedOffset>::parse_from_rfc3339("2026-01-01T08:30:00+09:00").unwrap(),
        }
    }

    pub fn record(date: NaiveDate, actual: Option<Regime>, judgments: Vec<Judgment>) -> DayRecord {
        DayRecord {
            date,
            judgments,
            plan: DayPlan {
                date,
                decision: Decision::Trade { regime: Regime::Up, share: 1.0, voters: vec![] },
                instrument: None,
                budget_krw: 1_000_000,
            },
            fills: vec![],
            exit_reason: None,
            realized_pnl_krw: 10_000.0,
            carryover_pnl_krw: 0.0,
            index_open: Some(100.0),
            index_close: Some(101.0),
            actual_regime: actual,
            carryover: false,
            mode: TradingMode::Paper,
            midday_judgments: vec![],
            midday_outcome: None,
            midday_index: None,
            midday_actual_regime: None,
            manual_resumes: vec![],
        }
    }

    #[test]
    fn journal_roundtrip_and_scored() {
        let dir = tempfile::tempdir().unwrap();
        let d = |n| NaiveDate::from_ymd_opt(2026, 1, n).unwrap();
        // 일부러 날짜 역순으로 저장한다.
        for (n, actual) in [(3, Some(Regime::Down)), (2, None), (1, Some(Regime::Up))] {
            save_day(dir.path(), &record(d(n), actual, vec![judgment(d(n), "A", Regime::Up)])).unwrap();
        }
        let all = load_all(dir.path()).unwrap();
        assert_eq!(all.iter().map(|r| r.date).collect::<Vec<_>>(), [d(1), d(2), d(3)]);
        let scored = to_scored(&all);
        assert_eq!(scored.iter().map(|s| s.date).collect::<Vec<_>>(), [d(1), d(3)]);
        assert_eq!(scored[1].picks, vec![("A".to_string(), Regime::Up)]);
    }

    #[test]
    fn save_overwrites_same_date_and_corrupt_file_errs() {
        let dir = tempfile::tempdir().unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        save_day(dir.path(), &record(date, None, vec![])).unwrap();
        save_day(dir.path(), &record(date, Some(Regime::Up), vec![])).unwrap();
        assert_eq!(load_all(dir.path()).unwrap().len(), 1);
        assert!(load_all(&dir.path().join("none")).unwrap().is_empty());
        std::fs::write(dir.path().join("journal/2026-01-02.json"), "{bad").unwrap();
        assert!(load_all(dir.path()).is_err());
    }
}
