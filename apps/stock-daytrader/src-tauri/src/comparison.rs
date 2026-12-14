use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::config::{Market, Settings};
use crate::journal::{self, DayRecord};
use crate::runtime::index_bars_name;
use crate::storage;
use crate::strategy::Bar;

mod simulation;

/// 상승 판단 때 비교하는 2배·1배 종목. 매핑을 바꿔도 이 둘을 비교한다.
pub const UP_CODES: [&str; 2] = ["122630", "069500"];

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub pnl: f64,
    pub trades: u32,
    pub wins: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComparisonDay {
    pub date: NaiveDate,
    pub results: Option<[Outcome; 4]>,
    pub reason: Option<String>,
    pub backfilled: bool,
    pub budget: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Total {
    pub pnl: f64,
    pub trades: u32,
    pub wins: u32,
    pub worst_day: Option<f64>,
    pub max_drawdown: f64,
}

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct ComparisonReport {
    pub days: Vec<ComparisonDay>,
    pub totals: [Total; 4],
}

fn path(dir: &Path, date: NaiveDate) -> PathBuf {
    dir.join("comparison").join(format!("{date}.json"))
}

/// 저장된 그날 분봉으로 네 조합을 돌린다. 입력이 빠지면 0원이 아니라 결과 없음과 사유를 남긴다.
pub fn settle(dir: &Path, settings: &Settings, record: &DayRecord, backfilled: bool) -> ComparisonDay {
    let day_dir = dir.join("bars").join(record.date.to_string());
    let read = |name: &str| storage::read_json::<Vec<Bar>>(&day_dir.join(format!("{name}.json"))).map(Option::unwrap_or_default).map_err(|e| format!("{name} 분봉 읽기 실패: {e:#}"));
    let result = (|| {
        let codes = UP_CODES.into_iter().chain([settings.mapping.down.code.as_str(), settings.mapping.sideways.code.as_str()]);
        let bars = codes.map(|code| Ok((code.to_string(), read(code)?))).collect::<Result<BTreeMap<_, _>, String>>()?;
        simulation::simulate(record, &bars, &read(index_bars_name(Market::Kr))?, settings)
    })();
    ComparisonDay { date: record.date, budget: record.plan.budget_krw, backfilled, results: result.as_ref().ok().copied(), reason: result.err() }
}

pub fn save(dir: &Path, day: &ComparisonDay) -> anyhow::Result<()> {
    storage::write_json_atomic(&path(dir, day.date), day)
}

/// 마감한 날마다 저장된 결과를 쓰고, 없으면 지금 설정으로 다시 계산한다. 누적은 결과가 있는 날만 더한다.
pub fn report(dir: &Path, settings: &Settings) -> anyhow::Result<ComparisonReport> {
    let mut days = Vec::new();
    for record in journal::load_all(dir)?.into_iter().filter(|r| r.index_close.is_some()) {
        let saved = storage::read_json::<ComparisonDay>(&path(dir, record.date))?;
        days.push(saved.unwrap_or_else(|| settle(dir, settings, &record, true)));
    }
    let mut totals = [Total::default(); 4];
    for (i, total) in totals.iter_mut().enumerate() {
        let mut peak = 0.0_f64;
        for o in days.iter().filter_map(|d| d.results.map(|r| r[i])) {
            total.pnl += o.pnl;
            total.trades += o.trades;
            total.wins += o.wins;
            total.worst_day = Some(total.worst_day.map_or(o.pnl, |w| w.min(o.pnl)));
            peak = peak.max(total.pnl);
            total.max_drawdown = total.max_drawdown.max(peak - total.pnl);
        }
    }
    Ok(ComparisonReport { days, totals })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{journal, storage};

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap()
    }

    #[test]
    fn report_uses_saved_days_once_in_chronological_order_and_excludes_missing_inputs() {
        let dir = tempfile::tempdir().unwrap();
        for (day, pnl) in [(10, -40.0), (8, 100.0), (11, 50.0)] {
            let date = date(day);
            let outcome = Outcome { pnl, trades: 1, wins: u32::from(pnl > 0.0) };
            let settled = ComparisonDay { date, results: Some([outcome; 4]), reason: None, backfilled: false, budget: 123_000 };
            storage::write_json_atomic(&dir.path().join(format!("comparison/{date}.json")), &settled).unwrap();
            journal::save_day(dir.path(), &journal::tests::record(date, None, vec![])).unwrap();
        }
        let date_without_bars = date(9);
        journal::save_day(dir.path(), &journal::tests::record(date_without_bars, None, vec![])).unwrap();
        let mut unfinished = journal::tests::record(date(14), None, vec![]);
        unfinished.index_close = None;
        journal::save_day(dir.path(), &unfinished).unwrap();

        let report = report(dir.path(), &Settings::default()).unwrap();
        assert_eq!(report.days.iter().map(|day| day.date).collect::<Vec<_>>(), [date(8), date(9), date(10), date(11)]);
        assert_eq!(report.days[0].budget, 123_000);
        assert!(report.days[1].results.is_none());
        assert!(report.days[1].reason.is_some());
        assert!(report.days[1].backfilled);
        assert_eq!(report.totals, [Total { pnl: 110.0, trades: 3, wins: 2, worst_day: Some(-40.0), max_drawdown: 40.0 }; 4]);
    }
}
