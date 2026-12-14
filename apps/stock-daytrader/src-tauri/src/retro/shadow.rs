//! 주문과 분리한 구간별 비교. 각 구간은 미보유·동일 예산으로 시작한다.
use super::*;
use crate::config::Market;
use crate::judgment::{Judgment, JudgmentStatus};
use chrono::Duration;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelResult {
    model: String,
    pnl: Option<f64>,
    contribution: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Comparison {
    afternoon: bool,
    regime: Option<Regime>,
    score_index: Option<f64>,
    execution_index: Option<f64>,
    execution_return_pct: Option<f64>,
    close_time: String,
    vote_share: Option<f64>,
    forecasts: usize,
    probability: Option<f64>,
    gap: Option<f64>,
    min_gap: f64,
    baseline: Option<f64>,
    filtered_pnl: Option<f64>,
    rest_pnl: Option<f64>,
    single_pnl: Option<f64>,
    timed_pnl: Option<f64>,
    hold_minutes: u32,
    one_x_pnl: Option<f64>,
    two_x_pnl: Option<f64>,
    models: Vec<ModelResult>,
}

pub(super) struct Replay<'a> {
    pub market: Market,
    pub record: &'a DayRecord,
    pub bars: &'a BTreeMap<String, Vec<Bar>>,
    pub index: &'a [Bar],
    pub mapping: &'a Mapping,
    pub risk: &'a RiskSettings,
    pub times: &'a Times,
    pub fee: f64,
    pub slip: f64,
}

fn majority(votes: &[&Judgment], omit: Option<usize>) -> Option<Regime> {
    let mut counts = BTreeMap::new();
    let mut n = 0;
    for (i, j) in votes.iter().enumerate() {
        if Some(i) != omit {
            *counts.entry(j.regime?).or_insert(0) += 1;
            n += 1;
        }
    }
    counts
        .into_iter()
        .find(|(_, count)| count * 2 > n)
        .map(|(r, _)| r)
}

impl Replay<'_> {
    pub fn compare(&self) -> Vec<Comparison> {
        if self.market != Market::Kr || self.record.plan.budget_krw == 0 {
            return vec![];
        }
        let Ok(midday) = crate::clock::parse_hm(&self.times.midday_plan) else {
            return vec![];
        };
        let mut rows = vec![self.period(
            self.market.open(),
            &self.record.judgments,
            &self.record.plan.decision,
        )];
        if let Some(MiddayOutcome::Applied { decision, .. }) = &self.record.midday_outcome {
            rows.push(self.period(midday, &self.record.midday_judgments, decision));
        }
        rows
    }

    fn run(
        &self,
        start: NaiveTime,
        regime: Regime,
        instrument: &Instrument,
        risk: &RiskSettings,
        times: &Times,
    ) -> Option<crate::backtest::DayResult> {
        let all = self.bars.get(&instrument.code)?;
        let end = DayTimes::from(times).ok()?.force_close;
        let bars = all.get(all.partition_point(|b| b.time < start)..)?;
        let last = bars.iter().position(|b| b.time == end)?;
        if bars.first()?.time != start
            || bars[..=last]
                .windows(2)
                .any(|w| w[1].time - w[0].time != Duration::minutes(1))
            || bars[..=last]
                .iter()
                .any(|b| !(b.open > 0.0 && b.close > 0.0))
        {
            return None;
        }
        let index = &self.index[self.index.partition_point(|b| b.time < start)..];
        simulate(
            self.record,
            regime,
            instrument,
            &bars[..=last],
            index,
            risk,
            times,
            self.fee,
            self.slip,
        )
    }

    fn period(&self, start: NaiveTime, judgments: &[Judgment], decision: &Decision) -> Comparison {
        let afternoon = start != self.market.open();
        let regime = decision.prediction();
        let vote_share = match decision {
            Decision::Trade { share, .. }
            | Decision::Rest {
                reason: RestReason::SidewaysVote { share, .. },
            } => Some(*share),
            _ => None,
        };
        let votes: Vec<_> = judgments
            .iter()
            .filter(|j| j.status == JudgmentStatus::Ok && j.regime.is_some())
            .collect();
        let fs: Vec<_> = votes.iter().filter_map(|j| j.forecast.as_ref()).collect();
        let mut means = BTreeMap::new();
        let mut results = BTreeMap::new();
        for r in [Regime::Up, Regime::Down, Regime::Sideways] {
            if !fs.is_empty() {
                let sum: f64 = fs
                    .iter()
                    .map(|f| match r {
                        Regime::Up => f.p_up,
                        Regime::Down => f.p_down,
                        Regime::Sideways => f.p_sideways,
                    })
                    .sum();
                means.insert(r, sum / fs.len() as f64);
            }
            results.insert(
                r,
                self.run(start, r, mapped(self.mapping, r), self.risk, self.times)
                    .map(|x| x.pnl),
            );
        }
        let probability = regime.and_then(|r| means.get(&r).copied());
        let gap = probability.map(|p| {
            p - means
                .iter()
                .filter(|(r, _)| Some(**r) != regime)
                .map(|(_, v)| *v)
                .fold(0.0, f64::max)
        });
        let pnl = |r: Option<Regime>| r.map_or(Some(0.0), |r| results[&r]);
        let base = pnl(majority(&votes, None));
        let models = votes
            .iter()
            .enumerate()
            .map(|(i, j)| ModelResult {
                model: j.model_id.clone(),
                pnl: pnl(j.regime),
                contribution: base
                    .zip(pnl(majority(&votes, Some(i))))
                    .map(|(all, without)| all - without),
            })
            .collect();
        let baseline = regime.and_then(|r| results[&r]);
        let min_gap = self.risk.shadow_min_gap;
        let filtered_pnl = gap.and_then(|g| if g < min_gap { Some(0.0) } else { baseline });
        let hold_minutes = self.risk.shadow_hold_minutes;
        let (mut single_pnl, mut timed_pnl) = (None, None);
        let sideways = afternoon && regime == Some(Regime::Sideways);
        if sideways {
            let risk = RiskSettings {
                max_entries_per_day: 1,
                ..self.risk.clone()
            };
            let single = |times| {
                self.run(
                    start,
                    Regime::Sideways,
                    &self.mapping.sideways,
                    &risk,
                    times,
                )
            };
            if let Some(day) = single(self.times) {
                single_pnl = Some(day.pnl);
                timed_pnl = single_pnl;
                if let Some(buy) = day.fills.first() {
                    let end = crate::clock::parse_hm(&self.times.force_close).ok();
                    let elapsed = Duration::minutes(hold_minutes.into());
                    if end.is_some_and(|t| elapsed < t - buy.time) && hold_minutes > 0 {
                        let times = Times {
                            force_close: (buy.time + elapsed).format("%H:%M").to_string(),
                            ..self.times.clone()
                        };
                        timed_pnl = single(&times).map(|r| r.pnl);
                    }
                }
            }
        }
        let one_x_pnl =
            if self.mapping.sideways.code == "069500" && self.mapping.up.code == "122630" {
                let instrument = Instrument {
                    strategy: self.mapping.up.strategy.clone(),
                    ..self.mapping.sideways.clone()
                };
                self.run(start, Regime::Up, &instrument, self.risk, self.times)
                    .map(|r| r.pnl)
            } else {
                None
            };
        let score_index = if afternoon {
            self.record.midday_index
        } else {
            self.record.index_open
        };
        let execution_index = if afternoon {
            self.record.replan_index
        } else {
            self.record.index_open
        }
        .or_else(|| self.index.iter().find(|b| b.time == start).map(|b| b.open))
        .filter(|v| *v > 0.0);
        let close_time = self.times.force_close.clone();
        let close = crate::clock::parse_hm(&close_time)
            .ok()
            .and_then(|t| self.index.iter().find(|b| b.time == t))
            .map(|b| b.open)
            .filter(|v| *v > 0.0);
        let execution_return_pct = execution_index
            .zip(close)
            .map(|(base, price)| (price - base) * 100.0 / base);
        Comparison {
            score_index,
            execution_index,
            execution_return_pct,
            close_time,
            afternoon,
            regime,
            vote_share,
            forecasts: fs.len(),
            probability,
            gap,
            min_gap,
            baseline,
            filtered_pnl,
            rest_pnl: sideways.then_some(0.0),
            single_pnl,
            timed_pnl,
            hold_minutes,
            one_x_pnl,
            two_x_pnl: (self.mapping.up.code == "122630")
                .then_some(results[&Regime::Up])
                .flatten(),
            models,
        }
    }
}
