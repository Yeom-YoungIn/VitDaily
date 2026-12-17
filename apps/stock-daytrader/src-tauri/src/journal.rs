use crate::quantity::Quantity;
use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use serde::{Deserialize, Serialize};

use crate::broker::{Fill, Side};
use crate::config::{Instrument, TradingMode};
use crate::judgment::{Judgment, Regime};
use crate::risk::ExitReason;
use crate::scoring::ScoredDay;
use crate::session::DayPlan;
use crate::storage::{read_json, write_json_atomic};
use crate::vote::Decision;

/// 12:50 정오 재판단의 결과
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MiddayOutcome {
    Applied {
        decision: Decision,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instrument: Option<Instrument>,
    },
    KeptMorning {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        vote: Option<Decision>,
    },
    Refused { reason: String },
    Skipped { reason: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuyFailure {
    pub signal_time: Option<NaiveTime>,
    pub action: crate::session::Action,
    pub reason: String,
    pub uncertain: bool,
}

/// 장 마감 동시호가 야간 매수 체결분. 다음 거래일 아침 시가에 판다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OvernightBuy {
    pub code: String,
    pub qty: u64,
    pub avg_price: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DayRecord {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub exit_reasons: BTreeMap<usize, Option<ExitReason>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buy_failures: Vec<BuyFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replan_index: Option<f64>,
    pub date: NaiveDate,
    pub judgments: Vec<Judgment>,
    pub plan: DayPlan,
    pub fills: Vec<Fill>,
    /// 이월 정리 매도의 체결 인덱스별 매입 단가.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub carry_fill_costs: BTreeMap<usize, f64>,
    pub exit_reason: Option<ExitReason>,
    pub realized_pnl_krw: f64,
    /// 전날 이월 보유분 정리 손익. 오늘 실현손익과 따로 둔다.
    #[serde(default)]
    pub carryover_pnl_krw: f64,
    /// 전날 야간 보유분 아침 매도 손익. 이월 손익과 따로 둔다.
    #[serde(default)]
    pub overnight_pnl_krw: f64,
    /// 오늘 장 마감에 산 야간 보유분
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overnight: Option<OvernightBuy>,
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
    /// 국내는 모델에 공개한 시점, 기존 일지와 해외는 재계획 시점의 지수.
    #[serde(default)]
    pub midday_index: Option<f64>,
    #[serde(default)]
    pub midday_actual_regime: Option<Regime>,
    /// 재계획 시점 지수(`replan_index`) 대비 종가. 오후 매매가 실제로 겪은 방향이다.
    #[serde(default)]
    pub replan_actual_regime: Option<Regime>,
    #[serde(default)]
    pub manual_resumes: Vec<NaiveTime>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TradeRow {
    pub at: NaiveDateTime,
    pub code: String,
    pub name: String,
    pub side: Side,
    pub qty: Quantity,
    pub price: f64,
    pub amount: f64,
    pub realized_pnl: Option<f64>,
    pub status: &'static str,
    pub exit_reason: Option<&'static str>,
}

/// `live`는 엔진 메모리의 오늘 기록이다. 일지는 장 마감에 저장되므로 그 전에는 이것으로 오늘 체결을 보인다.
pub fn trades(dir: &Path, from: NaiveDate, to: NaiveDate, fee_rate: f64, live: Option<&DayRecord>) -> anyhow::Result<Vec<TradeRow>> {
    let range = from..=to;
    let mut live = live.filter(|day| range.contains(&day.date));
    let mut rows = Vec::new();
    for path in journal_paths(dir)? {
        let date = path.file_stem().and_then(|name| name.to_str()).and_then(|name| name.parse::<NaiveDate>().ok());
        if date.is_some_and(|date| range.contains(&date)) {
            if let Some(day) = read_json::<DayRecord>(&path)?.filter(|day| range.contains(&day.date)) {
                // 대시보드와 같은 규칙: 같은 날이면 메모리 기록을 쓰되, 저장본 체결이 더 많으면 저장본을 쓴다.
                match live {
                    Some(l) if l.date == day.date && l.fills.len() >= day.fills.len() => continue,
                    Some(l) if l.date == day.date => live = None,
                    _ => {}
                }
                rows.extend(trades_for_day(&day, fee_rate));
            }
        }
    }
    if let Some(day) = live {
        rows.extend(trades_for_day(day, fee_rate));
    }
    rows.sort_by_key(|row| Reverse(row.at));
    Ok(rows)
}

impl DayRecord {
    pub fn exit_label(&self, index: usize) -> Option<&'static str> {
        self.exit_reasons.get(&index).map(|r| r.map_or("전략 매도", crate::risk::exit_ko))
    }
}

pub fn trades_for_day(day: &DayRecord, fee_rate: f64) -> Vec<TradeRow> {
    let mut holdings = BTreeMap::<&str, (Quantity, f64)>::new();
    let afternoon = match &day.midday_outcome {
        Some(MiddayOutcome::Applied { instrument, .. }) => instrument.as_ref(),
        _ => None,
    };
    day.fills
        .iter()
        .enumerate()
        .map(|(index, fill)| {
            let amount = fill.qty.shares() * fill.price;
            let entry_price = match fill.side {
                Side::Buy => {
                    let (qty, avg) = holdings.entry(&fill.code).or_default();
                    let cost = qty.shares() * *avg + amount;
                    *qty += fill.qty;
                    if *qty > 0 {
                        *avg = cost / qty.shares();
                    }
                    None
                }
                Side::Sell => day.carry_fill_costs.get(&index).copied().or_else(|| {
                    let (qty, avg) = holdings.get_mut(fill.code.as_str())?;
                    let price = (*qty >= fill.qty).then_some(*avg);
                    *qty = qty.saturating_sub(fill.qty);
                    price
                }),
            };
            let name = day.plan.instrument.iter().chain(afternoon)
                .find(|i| i.code == fill.code && !i.name.is_empty())
                .map_or_else(|| fill.code.clone(), |i| i.name.clone());
            TradeRow {
                at: day.date.and_time(fill.time),
                code: fill.code.clone(),
                name,
                side: fill.side,
                qty: fill.qty,
                price: fill.price,
                amount,
                realized_pnl: entry_price.map(|entry| {
                    let cost = fill.qty.shares() * entry;
                    // 실현 손익 = 매도액 - 매입원가 - (매도액 + 매입원가) × 추정 수수료율.
                    amount - cost - fee_rate * (amount + cost)
                }),
                status: "체결",
                exit_reason: day.exit_label(index),
            }
        })
        .collect()
}

/// 날짜당 파일 하나. 같은 날짜를 다시 저장하면 덮어쓴다.
pub fn save_day(dir: &Path, r: &DayRecord) -> anyhow::Result<()> {
    write_json_atomic(&dir.join("journal").join(format!("{}.json", r.date)), r)
}

pub fn load_day(dir: &Path, date: NaiveDate) -> anyhow::Result<Option<DayRecord>> {
    read_json(&dir.join("journal").join(format!("{date}.json")))
}

/// `date` 직전에 일지가 있는 날의 야간 매수 기록.
/// shortcut: 10일 넘는 휴장은 보지 않는다, 그런 연휴가 생기면 휴장일 API로 찾는다.
pub fn last_overnight(dir: &Path, date: NaiveDate) -> Option<OvernightBuy> {
    for d in (1..=10).filter_map(|n| date.checked_sub_days(chrono::Days::new(n))) {
        match load_day(dir, d) {
            // 체결 없이 쉰 날(휴장일, 휴장일 확인 실패 등)은 야간분이 그대로라 직전 거래일 기록을 본다.
            Ok(Some(r)) if matches!(r.plan.decision, Decision::Rest { .. }) && r.fills.is_empty() => {}
            Ok(Some(r)) => return r.overnight,
            Ok(None) => {}
            Err(e) => {
                log::warn!("{d} 일지를 읽지 못해 야간 보유 기록을 모릅니다: {e:#}");
                return None;
            }
        }
    }
    None
}

/// 같은 날 엔진이 다시 돌았을 때 앞 기록에 뒤 실행을 더한다. 오전 판단·계획·정오 기록은 앞 것을, 체결·손익은 합친다.
pub fn merge_same_day(prev: DayRecord, next: DayRecord) -> DayRecord {
    let mut fills = prev.fills;
    let fill_offset = fills.len();
    fills.extend(next.fills);
    let mut carry_fill_costs = prev.carry_fill_costs;
    carry_fill_costs.extend(next.carry_fill_costs.into_iter().map(|(i, price)| (i + fill_offset, price)));
    let mut exit_reasons = prev.exit_reasons;
    exit_reasons.extend(next.exit_reasons.into_iter().map(|(i, r)| (i + fill_offset, r)));
    let mut buy_failures = prev.buy_failures;
    buy_failures.extend(next.buy_failures);
    let mut manual_resumes = prev.manual_resumes;
    manual_resumes.extend(next.manual_resumes);
    DayRecord {
        fills,
        carry_fill_costs,
        exit_reasons,
        buy_failures,
        replan_index: prev.replan_index.or(next.replan_index),
        manual_resumes,
        exit_reason: prev.exit_reason.or(next.exit_reason),
        realized_pnl_krw: prev.realized_pnl_krw + next.realized_pnl_krw,
        carryover_pnl_krw: prev.carryover_pnl_krw + next.carryover_pnl_krw,
        overnight_pnl_krw: prev.overnight_pnl_krw + next.overnight_pnl_krw,
        overnight: next.overnight.or(prev.overnight),
        index_open: prev.index_open.or(next.index_open),
        index_close: next.index_close.or(prev.index_close),
        actual_regime: next.actual_regime.or(prev.actual_regime),
        carryover: prev.carryover || next.carryover,
        midday_judgments: if prev.midday_judgments.is_empty() { next.midday_judgments } else { prev.midday_judgments },
        midday_outcome: prev.midday_outcome.or(next.midday_outcome),
        midday_index: prev.midday_index.or(next.midday_index),
        midday_actual_regime: prev.midday_actual_regime.or(next.midday_actual_regime),
        replan_actual_regime: prev.replan_actual_regime.or(next.replan_actual_regime),
        ..prev
    }
}

fn journal_paths(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let day_dir = dir.join("journal");
    let mut paths: Vec<_> = match std::fs::read_dir(&day_dir) {
        Ok(rd) => rd.collect::<Result<Vec<_>, _>>()?.into_iter().map(|e| e.path()).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    paths.retain(|p| p.extension().is_some_and(|x| x == "json"));
    Ok(paths)
}

pub fn load_all(dir: &Path) -> anyhow::Result<Vec<DayRecord>> {
    let mut out = Vec::new();
    for p in journal_paths(dir)? {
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
            forecast: None,
            evidence_grade: None,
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
                budget_krw: 1_000_000, fractional: false,
            },
            fills: vec![],
            carry_fill_costs: BTreeMap::new(),
            exit_reasons: BTreeMap::new(),
            buy_failures: vec![],
            replan_index: None,
            exit_reason: None,
            realized_pnl_krw: 10_000.0,
            carryover_pnl_krw: 0.0,
            overnight_pnl_krw: 0.0,
            overnight: None,
            index_open: Some(100.0),
            index_close: Some(101.0),
            actual_regime: actual,
            carryover: false,
            mode: TradingMode::Paper,
            midday_judgments: vec![],
            midday_outcome: None,
            midday_index: None,
            midday_actual_regime: None,
            replan_actual_regime: None,
            manual_resumes: vec![],
        }
    }

    #[test]
    fn last_overnight_skips_holiday_journals() {
        let dir = tempfile::tempdir().unwrap();
        let d = |day| NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        let mut fri = record(d(18), None, vec![]);
        fri.overnight = Some(OvernightBuy { code: "069500".into(), qty: 1, avg_price: 79_900.0 });
        save_day(dir.path(), &fri).unwrap();
        for day in [19, 20] {
            let mut r = record(d(day), None, vec![]);
            r.plan.decision = Decision::Rest { reason: crate::vote::RestReason::NotTradingDay };
            save_day(dir.path(), &r).unwrap();
        }
        assert_eq!(last_overnight(dir.path(), d(21)), fri.overnight, "주말 휴장 일지를 건너뛰고 금요일 기록을 본다");
        let mut thu = record(d(17), None, vec![]);
        thu.overnight = Some(OvernightBuy { code: "069500".into(), qty: 2, avg_price: 80_000.0 });
        save_day(dir.path(), &thu).unwrap();
        assert_eq!(last_overnight(dir.path(), d(18)), thu.overnight);
        save_day(dir.path(), &record(d(22), None, vec![])).unwrap();
        assert_eq!(last_overnight(dir.path(), d(23)), None, "직전 거래일에 야간 기록이 없으면 더 거슬러 가지 않는다");
    }

    #[test]
    fn last_overnight_skips_rest_day_without_fills() {
        let dir = tempfile::tempdir().unwrap();
        let d = |day| NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        let mut thu = record(d(24), None, vec![]);
        thu.overnight = Some(OvernightBuy { code: "069500".into(), qty: 1, avg_price: 79_900.0 });
        save_day(dir.path(), &thu).unwrap();
        // 휴장일 확인 API가 실패한 공휴일
        let mut hol = record(d(25), None, vec![]);
        hol.plan.decision = Decision::Rest { reason: crate::vote::RestReason::DataError };
        save_day(dir.path(), &hol).unwrap();
        assert_eq!(last_overnight(dir.path(), d(28)), thu.overnight, "체결 없이 쉰 날은 건너뛴다");
        hol.fills = vec![fill(Side::Sell, 1, 80_000.0, 0)];
        save_day(dir.path(), &hol).unwrap();
        assert_eq!(last_overnight(dir.path(), d(28)), None, "쉰 날이라도 팔았으면 거기서 멈춘다");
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

    #[test]
    fn trades_realized_pnl_with_fee() {
        let dir = tempfile::tempdir().unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        let mut day = record(date, None, vec![]);
        day.fills = vec![
            fill(Side::Buy, 1, 10_000.0, 0),
            fill(Side::Buy, 3, 14_000.0, 1),
            fill(Side::Sell, 2, 15_000.0, 2),
        ];
        save_day(dir.path(), &day).unwrap();
        day.date = date.pred_opt().unwrap();
        save_day(dir.path(), &day).unwrap();

        let rows = trades(dir.path(), date, date, 0.00015, None).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].at, date.and_hms_opt(10, 2, 0).unwrap());
        assert_eq!(rows[0].amount, 30_000.0);
        assert!((rows[0].realized_pnl.unwrap() - 3991.6).abs() < 1e-8);
        assert_eq!(rows[1].realized_pnl, None);
        std::fs::write(dir.path().join("journal/2026-01-01.json"), "{bad").unwrap();
        assert!(trades(dir.path(), date, date, 0.00015, None).is_ok());
        let earlier = date.pred_opt().unwrap();
        assert!(trades(dir.path(), earlier, date, 0.00015, None).is_err());
    }

    #[test]
    fn trades_include_live_day_before_journal_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        let mut live = record(date, None, vec![]);
        live.fills = vec![fill(Side::Buy, 1, 10_000.0, 0)];
        assert_eq!(trades(dir.path(), date, date, 0.00015, Some(&live)).unwrap().len(), 1, "일지 저장 전 오늘 체결을 보인다");

        // 저장 직전 스냅샷이면 저장본에 체결이 더 있다. 그때는 저장본만 쓴다(중복 없음).
        let mut saved = live.clone();
        saved.fills.push(fill(Side::Sell, 1, 10_500.0, 1));
        save_day(dir.path(), &saved).unwrap();
        assert_eq!(trades(dir.path(), date, date, 0.00015, Some(&live)).unwrap().len(), 2);
    }

    #[test]
    fn carry_trade_pnl_requires_recorded_entry_price() {
        let dir = tempfile::tempdir().unwrap();
        let date = NaiveDate::from_ymd_opt(2026, 1, 2).unwrap();
        let mut day = record(date, None, vec![]);
        day.carryover = true;
        day.fills = vec![fill(Side::Sell, 2, 15_000.0, 0)];
        save_day(dir.path(), &day).unwrap();

        let rows = trades(dir.path(), date, date, 0.00015, None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].realized_pnl, None);

        let mut next = record(date, None, vec![]);
        next.fills = vec![fill(Side::Sell, 2, 15_000.0, 1)];
        next.carry_fill_costs.insert(0, 13_000.0);
        save_day(dir.path(), &merge_same_day(day, next)).unwrap();

        let rows = trades(dir.path(), date, date, 0.00015, None).unwrap();
        assert!((rows[0].realized_pnl.unwrap() - 3991.6).abs() < 1e-8);
        assert_eq!(rows[1].realized_pnl, None);
    }

    fn fill(side: Side, qty: u64, price: f64, minute: u32) -> Fill {
        Fill {
            side,
            code: "069500".into(),
            qty: qty.into(),
            price,
            time: NaiveTime::from_hms_opt(10, minute, 0).unwrap(),
        }
    }
}
