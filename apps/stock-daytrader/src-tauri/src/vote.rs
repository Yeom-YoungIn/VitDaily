use crate::config::VoteSettings;
use crate::judgment::{Judgment, Regime};
use crate::scoring::ModelScore;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RestReason {
    NoJudgments,
    SidewaysVote { share: f64, voters: Vec<String>, instrument: crate::config::Instrument },
    LowShare { share: f64 },
    /// 이긴 장 유형 투표자 `total` 중 근거 1등급·등급 없음이 `weak`로 과반
    WeakEvidence { weak: usize, total: usize },
    Halted,
    StoppedByUser,
    NotTradingDay,
    StartedLate,
    /// 하루 투입금 미설정(0). 일일 손실 한도가 꺼진 채로 거래하지 않는다.
    NoBudget,
    /// 일지·계좌·휴장일을 읽지 못해 판단할 수 없음
    DataError,
    /// 미장 전용: 하루 투입금으로 계획 종목 1주도 살 수 없음
    BudgetBelowOneShare,
    /// 이 장 유형에는 거래하지 않는 엔진(비트코인: 업비트 하락·횡보, ETF 횡보)
    RegimeRest { regime: Regime },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Decision {
    Trade { regime: Regime, share: f64, voters: Vec<String> },
    Rest { reason: RestReason },
}

impl Decision {
    /// 거래 여부와 별도로, 유효한 앙상블 예측을 돌려준다.
    pub fn prediction(&self) -> Option<Regime> {
        match self {
            Self::Trade { regime, .. } => Some(*regime),
            Self::Rest { reason: RestReason::SidewaysVote { .. } } => Some(Regime::Sideways),
            Self::Rest { reason: RestReason::RegimeRest { regime } } => Some(*regime),
            Self::Rest { .. } => None,
        }
    }

    pub fn rested_instrument(&self) -> Option<&crate::config::Instrument> {
        match self {
            Self::Rest { reason: RestReason::SidewaysVote { instrument, .. } } => Some(instrument),
            _ => None,
        }
    }
}

pub fn decide(judgments: &[Judgment], scores: &[ModelScore], s: &VoteSettings, rest_on_weak_evidence: bool) -> Decision {
    // 같은 모델의 파일이 여러 개면 가장 늦게 쓴 것만 투표한다.
    let mut latest: BTreeMap<&str, &Judgment> = BTreeMap::new();
    for j in judgments.iter().filter(|j| j.regime.is_some()) {
        let slot = latest.entry(j.model_id.as_str()).or_insert(j);
        if j.written_at > slot.written_at {
            *slot = j;
        }
    }

    let mut scores: Vec<&ModelScore> = scores.iter().collect();
    scores.sort_by(|a, b| b.accuracy.total_cmp(&a.accuracy).then_with(|| a.model_id.cmp(&b.model_id)));
    let ranked: Vec<(&Judgment, f64)> = scores
        .into_iter()
        .filter(|sc| sc.total as usize >= s.window_days)
        .filter_map(|sc| latest.get(sc.model_id.as_str()).map(|j| (*j, sc.accuracy)))
        .collect();
    let voters: Vec<(&Judgment, f64)> = if ranked.len() >= s.top_k {
        ranked.into_iter().take(s.top_k).collect()
    } else {
        latest.values().map(|j| (*j, 1.0)).collect()
    };

    let mut by_regime: BTreeMap<Regime, f64> = BTreeMap::new();
    let mut sum = 0.0;
    for (j, w) in &voters {
        let w = if s.use_confidence { w * j.confidence.unwrap_or(0.0) } else { *w };
        if let Some(r) = j.regime {
            *by_regime.entry(r).or_default() += w;
            sum += w;
        }
    }
    let Some((regime, top)) = by_regime.into_iter().max_by(|a, b| a.1.total_cmp(&b.1)) else {
        return Decision::Rest { reason: RestReason::NoJudgments };
    };
    if sum <= 0.0 {
        return Decision::Rest { reason: RestReason::NoJudgments };
    }
    let share = top / sum;
    if share < s.min_share {
        return Decision::Rest { reason: RestReason::LowShare { share } };
    }
    if rest_on_weak_evidence {
        // 등급 누락은 근거 없음으로 센다.
        let winners: Vec<_> = voters.iter().filter(|(j, _)| j.regime == Some(regime)).collect();
        let weak = winners.iter().filter(|(j, _)| matches!(j.evidence_grade, None | Some(1))).count();
        if weak * 2 > winners.len() {
            return Decision::Rest { reason: RestReason::WeakEvidence { weak, total: winners.len() } };
        }
    }
    Decision::Trade { regime, share, voters: voters.iter().map(|(j, _)| j.model_id.clone()).collect() }
}

pub fn rest_ko(r: &RestReason) -> String {
    match r {
        RestReason::SidewaysVote { .. } => "횡보 판단".into(),
        RestReason::NoJudgments => "판단 없음".into(),
        RestReason::LowShare { share } => format!("득표 부족 {:.0}%", share * 100.0),
        RestReason::WeakEvidence { weak, total } => format!("근거 약함 {weak}/{total}"),
        RestReason::Halted => "월 손실 정지".into(),
        RestReason::StoppedByUser => "사용자 중지".into(),
        RestReason::NotTradingDay => "휴장".into(),
        RestReason::StartedLate => "늦은 시작".into(),
        RestReason::NoBudget => "투입금 미설정".into(),
        RestReason::DataError => "데이터 오류".into(),
        RestReason::BudgetBelowOneShare => "투입금이 1주 가격보다 작음".into(),
        RestReason::RegimeRest { regime } => format!("{} 판단", crate::judgment::regime_ko(*regime)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::judgment::{Indicators, JudgmentStatus};
    use chrono::{DateTime, NaiveDate};

    fn j(model: &str, regime: Regime, written: &str) -> Judgment {
        Judgment {
            schema_version: 1,
            date: NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            model_id: model.into(),
            status: JudgmentStatus::Ok,
            regime: Some(regime),
            forecast: None,
            evidence_grade: None,
            confidence: None,
            reasons: vec![],
            indicators: Indicators {
                sp500_pct: None,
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
            written_at: DateTime::parse_from_rfc3339(written).unwrap(),
        }
    }

    fn sc(model: &str, accuracy: f64) -> ModelScore {
        ModelScore { model_id: model.into(), hits: 0, total: 20, accuracy }
    }

    fn vs() -> VoteSettings {
        VoteSettings { window_days: 20, top_k: 3, min_share: 0.6, use_confidence: false }
    }

    const T: &str = "2026-12-01T08:30:00+09:00";

    #[test]
    fn top_k_weighted_vote_trades() {
        let js = [j("a", Regime::Up, T), j("b", Regime::Up, T), j("c", Regime::Down, T), j("d", Regime::Down, T)];
        let scores = [sc("a", 0.7), sc("b", 0.6), sc("c", 0.5), sc("d", 0.2)];
        let Decision::Trade { regime, share, voters } = decide(&js, &scores, &vs(), false) else {
            panic!("expected trade");
        };
        assert_eq!(regime, Regime::Up);
        assert!((share - 1.3 / 1.8).abs() < 1e-9);
        assert_eq!(voters, ["a", "b", "c"]);
    }

    #[test]
    fn unsorted_scores_still_pick_top_k() {
        let js = [j("a", Regime::Up, T), j("b", Regime::Up, T), j("c", Regime::Down, T), j("d", Regime::Down, T)];
        let scores = [sc("d", 0.2), sc("c", 0.5), sc("b", 0.6), sc("a", 0.7)];
        let Decision::Trade { voters, .. } = decide(&js, &scores, &vs(), false) else { panic!("expected trade") };
        assert_eq!(voters, ["a", "b", "c"]);
    }

    #[test]
    fn split_vote_rests() {
        let js = [j("a", Regime::Up, T), j("b", Regime::Down, T)];
        assert_eq!(decide(&js, &[], &vs(), false), Decision::Rest { reason: RestReason::LowShare { share: 0.5 } });
    }

    #[test]
    fn duplicate_model_counts_once_with_latest_file() {
        let js = [
            j("a", Regime::Up, "2026-12-01T08:00:00+09:00"),
            j("a", Regime::Down, "2026-12-01T08:30:00+09:00"),
            j("b", Regime::Up, T),
        ];
        // 중복을 세면 Up 2/3 으로 거래하지만, 최신 파일만 세면 Up 1 : Down 1 이다.
        assert_eq!(decide(&js, &[], &vs(), false), Decision::Rest { reason: RestReason::LowShare { share: 0.5 } });
    }

    #[test]
    fn weak_evidence_majority_of_winning_voters_rests() {
        let g = |model, regime, grade| Judgment { evidence_grade: grade, ..j(model, regime, T) };
        // 이긴 상승 투표자 3명 중 1등급·등급 없음이 2명. 하락 투표자의 1등급은 세지 않는다.
        let weak = [g("a", Regime::Up, Some(1)), g("b", Regime::Up, None), g("c", Regime::Up, Some(3)), g("d", Regime::Down, Some(1))];
        let rest = Decision::Rest { reason: RestReason::WeakEvidence { weak: 2, total: 3 } };
        assert_eq!(decide(&weak, &[], &vs(), true), rest);
        assert!(matches!(decide(&weak, &[], &vs(), false), Decision::Trade { regime: Regime::Up, .. }), "설정이 꺼져 있으면 거래");
        // 정확히 절반은 과반이 아니다.
        let half = [g("a", Regime::Up, Some(1)), g("b", Regime::Up, None), g("c", Regime::Up, Some(2)), g("d", Regime::Up, Some(4))];
        assert!(matches!(decide(&half, &[], &vs(), true), Decision::Trade { .. }));
        // 득표 부족이 먼저 판정된다.
        let split = [g("a", Regime::Up, None), g("b", Regime::Down, None)];
        assert_eq!(decide(&split, &[], &vs(), true), Decision::Rest { reason: RestReason::LowShare { share: 0.5 } });
        assert_eq!(rest_ko(&RestReason::WeakEvidence { weak: 4, total: 6 }), "근거 약함 4/6");
    }

    #[test]
    fn no_judgments_rests() {
        assert_eq!(decide(&[], &[], &vs(), false), Decision::Rest { reason: RestReason::NoJudgments });
    }
}
