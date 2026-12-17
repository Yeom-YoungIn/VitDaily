//! 국장 야간 보유(장 마감 동시호가 매수 → 다음 날 시가 매도)의 수량 계산.

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyBar {
    pub date: NaiveDate,
    pub open: f64,
    pub close: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sizing {
    pub sigma_pct: f64,
    pub weight: f64,
    pub qty: u64,
}

/// 금→월 밤은 17년 평균 수익이 0 근처라 사지 않는다(Notion 주말 밤 분리 확인, 12/17).
pub fn skips_tonight(skip_friday: bool, date: NaiveDate) -> bool {
    skip_friday && date.weekday() == chrono::Weekday::Fri
}

/// `rows`는 날짜 오름차순, 마지막이 오늘이다. 밤 수익률 `open[i] / close[i-1] − 1`의 최근 `lookback`개 표본 표준편차로
/// 투입 비율 min(1, 목표 ÷ σ)를 정하고 정수 주로 내린다.
pub fn sizing(rows: &[DailyBar], budget_krw: f64, limit_price: u64, target_vol_pct: f64, lookback: usize) -> anyhow::Result<Sizing> {
    if lookback < 2 || rows.len() < lookback + 1 {
        anyhow::bail!("일봉 {}행으로는 최근 {lookback}밤 변동성을 계산할 수 없음", rows.len());
    }
    if limit_price == 0 || rows.iter().any(|r| !(r.open > 0.0 && r.close > 0.0)) {
        anyhow::bail!("가격이 0 이하인 일봉 또는 지정가");
    }
    let nights: Vec<f64> = rows[rows.len() - lookback - 1..].windows(2).map(|w| (w[1].open / w[0].close - 1.0) * 100.0).collect();
    let mean = nights.iter().sum::<f64>() / lookback as f64;
    let sigma_pct = (nights.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (lookback - 1) as f64).sqrt();
    if sigma_pct <= 0.0 {
        anyhow::bail!("밤 변동성이 0");
    }
    let weight = (target_vol_pct / sigma_pct).min(1.0);
    let qty = (budget_krw * weight / limit_price as f64).floor().max(0.0) as u64;
    Ok(Sizing { sigma_pct, weight, qty })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// 종가 100 고정, 시가가 +a%·−a% 번갈아 나오는 21행(11/01~11/21)
    pub(crate) fn rows(a: f64) -> Vec<DailyBar> {
        (0..21)
            .map(|i| DailyBar {
                date: NaiveDate::from_ymd_opt(2026, 11, 1 + i).unwrap(),
                open: 100.0 * (1.0 + if i % 2 == 0 { a } else { -a } / 100.0),
                close: 100.0,
            })
            .collect()
    }

    #[test]
    fn skips_friday_night_only_when_set() {
        let d = |day| NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        assert!(skips_tonight(true, d(18)), "금요일은 사지 않는다");
        assert!(!skips_tonight(true, d(17)) && !skips_tonight(false, d(18)), "목요일이나 설정을 끄면 산다");
    }

    #[test]
    fn sizing_scales_budget_by_target_over_sigma() {
        let s = sizing(&rows(1.0), 620_000.0, 80_000, 0.5, 20).unwrap();
        assert!((s.sigma_pct - (20.0f64 / 19.0).sqrt()).abs() < 1e-9, "표본 표준편차: {s:?}");
        assert_eq!(s.qty, 3, "620,000 × 0.4873 ÷ 80,000 = 3.78");
    }

    #[test]
    fn sizing_below_one_share_is_zero() {
        let s = sizing(&rows(5.0), 620_000.0, 80_000, 0.5, 20).unwrap();
        assert!((s.weight - 0.5 / (5.0 * (20.0f64 / 19.0).sqrt())).abs() < 1e-9, "비율 9.7%: {s:?}");
        assert_eq!(s.qty, 0, "0.76주는 0주");
    }

    #[test]
    fn sizing_needs_lookback_plus_one_rows() {
        assert!(sizing(&rows(1.0)[..20], 620_000.0, 80_000, 0.5, 20).is_err());
    }
}
