use std::collections::HashMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::judgment::Regime;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoredDay {
    pub date: NaiveDate,
    pub actual: Regime,
    pub picks: Vec<(String, Regime)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelScore {
    pub model_id: String,
    pub hits: u32,
    pub total: u32,
    pub accuracy: f64,
}

pub fn actual_regime(open: f64, close: f64, threshold_pct: f64) -> Regime {
    let change = (close - open) / open * 100.0;
    if change >= threshold_pct {
        Regime::Up
    } else if change <= -threshold_pct {
        Regime::Down
    } else {
        Regime::Sideways
    }
}

pub fn rolling_scores(days: &[ScoredDay], window: usize) -> Vec<ModelScore> {
    let mut recent: Vec<&ScoredDay> = days.iter().collect();
    recent.sort_by_key(|d| d.date);
    let skip = recent.len().saturating_sub(window);

    let mut counts: HashMap<&str, (u32, u32)> = HashMap::new();
    for day in &recent[skip..] {
        for (model, pick) in &day.picks {
            let e = counts.entry(model).or_default();
            e.1 += 1;
            if *pick == day.actual {
                e.0 += 1;
            }
        }
    }

    let mut scores: Vec<ModelScore> = counts
        .into_iter()
        .map(|(id, (hits, total))| ModelScore {
            model_id: id.to_string(),
            hits,
            total,
            accuracy: hits as f64 / total as f64,
        })
        .collect();
    scores.sort_by(|a, b| b.accuracy.total_cmp(&a.accuracy).then_with(|| a.model_id.cmp(&b.model_id)));
    scores
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actual_regime_thresholds() {
        assert_eq!(actual_regime(100.0, 100.5, 0.5), Regime::Up);
        assert_eq!(actual_regime(100.0, 99.5, 0.5), Regime::Down);
        assert_eq!(actual_regime(100.0, 100.49, 0.5), Regime::Sideways);
    }

    #[test]
    fn rolling_scores_uses_only_window() {
        let start = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let days: Vec<ScoredDay> = (0..25)
            .map(|i| ScoredDay {
                date: start + chrono::Duration::days(i),
                actual: Regime::Up,
                picks: vec![("A".into(), if i < 5 { Regime::Up } else { Regime::Down })],
            })
            .collect();
        let s = rolling_scores(&days, 20);
        assert_eq!(s.len(), 1);
        assert_eq!((s[0].hits, s[0].total, s[0].accuracy), (0, 20, 0.0));
    }

    #[test]
    fn rolling_scores_empty_and_oversized_window() {
        assert!(rolling_scores(&[], 20).is_empty());
        let d = ScoredDay {
            date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            actual: Regime::Up,
            picks: vec![("B".into(), Regime::Up), ("A".into(), Regime::Up)],
        };
        let s = rolling_scores(&[d], 20);
        assert_eq!(s.iter().map(|m| m.model_id.as_str()).collect::<Vec<_>>(), ["A", "B"]);
        assert_eq!(s[0].accuracy, 1.0);
    }
}
