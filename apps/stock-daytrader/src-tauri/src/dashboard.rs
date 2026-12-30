use std::cmp::Reverse;
use std::path::Path;

use chrono::{DateTime, Datelike, FixedOffset, Months, NaiveDate, NaiveTime, Timelike};
use serde::Serialize;

use crate::broker::{Balance, Side};
use crate::clock::{is_weekend, kst, parse_hm};
use crate::config::{RuntimeState, Settings, Times, TradingMode};
use crate::engine::EngineStatus;
use crate::journal::{trades_for_day, DayRecord, MiddayOutcome, TradeRow};
use crate::judgment::{load_judgments, regime_ko, Judgment, Regime};
use crate::risk::ExitReason;
use crate::config::Market;
use crate::runtime::ChartView;
use crate::vote::{rest_ko, Decision, RestReason};

#[derive(Debug, Clone, Serialize)]
pub struct DashboardDetails {
    pub metrics: Metrics,
    pub daily_pnl: Vec<DailyPnl>,
    pub plan_steps: Vec<PlanStep>,
    pub today_trades: TodayTrades,
    pub recent_trades: Vec<TradeRow>,
    pub connection: Connection,
}

#[derive(Debug, Clone, Serialize)]
pub struct Metrics {
    pub total_eval: Option<f64>,
    pub total_eval_delta: Option<f64>,
    pub month_return_pct: Option<f64>,
    pub month_pnl: Option<f64>,
    /// 이 엔진의 월 목표 수익률(%). 목표가 0이면 None
    pub month_target_pct: Option<f64>,
    pub today_realized: Option<f64>,
    pub today_realized_pct: Option<f64>,
    pub cash: Option<f64>,
    pub cash_ratio: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DailyPnl {
    pub date: NaiveDate,
    pub pnl: f64,
    /// 체결이 없던 거래일의 사유
    pub no_trade: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Connection {
    pub system_ok: Option<bool>,
    pub broker_ok: Option<bool>,
    pub detail: Option<String>,
}

pub struct DashboardInput<'a> {
    pub settings: &'a Settings,
    pub records: &'a [DayRecord],
    pub live_day: Option<&'a DayRecord>,
    pub balance: Option<&'a Balance>,
    /// 설정에 종목명이 없을 때 분봉 응답의 종목명을 빌려 쓴다
    pub chart: Option<&'a ChartView>,
    pub engine: &'a EngineStatus,
    pub state: &'a RuntimeState,
    pub now: DateTime<FixedOffset>,
    pub mode: TradingMode,
    pub broker_ok: Option<bool>,
    pub last_error: Option<&'a str>,
    pub shared_dir: &'a Path,
}

pub fn build(input: DashboardInput<'_>) -> anyhow::Result<DashboardDetails> {
    let DashboardInput {
        settings,
        records,
        live_day,
        balance,
        chart,
        engine,
        state,
        now,
        mode,
        broker_ok,
        last_error,
        shared_dir,
    } = input;
    let market = settings.market;
    let now = market.localize(now);
    let date = now.date_naive();
    let saved_day = records
        .iter()
        .find(|day| day.date == date && day.mode == mode);
    let live_day = live_day.filter(|day| day.date == date && day.mode == mode);
    let day = live_day.or(saved_day);
    // 일지 저장 직전 화면 스냅샷을 읽었다면 저장본에 마지막 체결이 더 들어 있을 수 있다.
    let financial_day = match (live_day, saved_day) {
        (Some(live), Some(saved)) if saved.fills.len() > live.fills.len() => Some(saved),
        _ => day,
    };
    let active = matches!(engine, EngineStatus::Running | EngineStatus::Stopping);
    let balance = balance.filter(|_| matches!(engine, EngineStatus::Running));
    let total_eval = balance.map(|balance| balance.total_eval_krw);
    let cash = balance.map(|balance| balance.cash_krw);
    let today_realized = financial_day.map(day_pnl_krw);
    let today_realized_pct = financial_day
        .filter(|day| day.plan.budget_krw > 0)
        .map(|day| day_pnl_krw(day) / day.plan.budget_krw as f64 * 100.0);
    let month = date.format("%Y-%m").to_string();
    let mut month_pnl = today_realized;
    let mut daily_pnl = Vec::new();
    let earliest = date
        .checked_sub_months(Months::new(3))
        .unwrap_or(NaiveDate::MIN);
    let mut recent_trades = Vec::new();
    let mut today_rows =
        financial_day.map_or_else(Vec::new, |day| trades_for_day(day, settings.fee_rate));
    today_rows.sort_by_key(|row| Reverse(row.at));
    recent_trades.extend(today_rows.iter().take(4).cloned());

    for day in records
        .iter()
        .rev()
        .filter(|day| day.mode == mode && day.date < date)
    {
        let pnl = day_pnl_krw(day);
        if day.date.year() == date.year() && day.date.month() == date.month() {
            *month_pnl.get_or_insert(0.0) += pnl;
        }
        if day.date >= earliest {
            daily_pnl.push(DailyPnl {
                date: day.date,
                pnl,
                no_trade: no_trade_reason(day),
            });
        }
        if recent_trades.len() < 4 {
            let mut rows = trades_for_day(day, settings.fee_rate);
            rows.sort_by_key(|row| Reverse(row.at));
            recent_trades.extend(rows.into_iter().take(4 - recent_trades.len()));
        }
    }
    daily_pnl.reverse();
    if let Some(day) = saved_day {
        daily_pnl.push(DailyPnl {
            date,
            pnl: day_pnl_krw(day),
            no_trade: no_trade_reason(day),
        });
    }
    for row in &mut recent_trades {
        if row.at.date() == date && row.name == row.code {
            let mapping = &settings.mapping;
            let name = [&mapping.up, &mapping.down, &mapping.sideways]
                .into_iter()
                .find(|item| item.code == row.code && !item.name.is_empty())
                .map(|item| &item.name)
                .or_else(|| chart.filter(|c| c.code == row.code && !c.name.is_empty()).map(|c| &c.name))
                .or_else(|| {
                    balance?
                        .positions
                        .iter()
                        .find(|item| item.code == row.code && !item.name.is_empty())
                        .map(|item| &item.name)
                });
            if let Some(name) = name {
                row.name.clone_from(name);
            }
        }
    }
    let baseline = state.monthly_baseline.as_ref().filter(|baseline| {
        baseline.month == month && baseline.mode == mode && baseline.value_krw > 0.0
    });
    let month_return_pct =
        baseline.map(|baseline| month_pnl.unwrap_or(0.0) / baseline.value_krw * 100.0);
    let target = match mode {
        TradingMode::Paper => settings.engines.paper.monthly_target_pct,
        TradingMode::Live => settings.engines.live.monthly_target_pct,
    };
    let metrics = Metrics {
        total_eval,
        total_eval_delta: None,
        month_return_pct,
        month_pnl,
        month_target_pct: Some(target).filter(|target| *target > 0.0),
        today_realized,
        today_realized_pct,
        cash,
        cash_ratio: cash
            .zip(total_eval.filter(|value| *value > 0.0))
            .map(|(cash, total)| cash / total * 100.0),
    };
    let last_error = last_error.or(match engine {
        EngineStatus::Failed(reason) => Some(reason),
        _ => None,
    });
    let market_closed = is_weekend(date)
        || day.is_some_and(|day| {
            matches!(
                day.plan.decision,
                Decision::Rest {
                    reason: RestReason::NotTradingDay
                }
            )
        });
    let stopped = state.halted || state.stopped_on == Some(date);
    let morning_judgments = if day.is_none() && !market_closed {
        let deadline = market.at(date, parse_hm(&settings.times.judge_deadline)?);
        load_judgments(shared_dir, date, deadline.min(now))
    } else {
        Vec::new()
    };
    let mut plan_steps = plan_steps(
        market,
        &settings.times,
        now.time(),
        PlanProgress {
            day,
            saved: live_day.is_none() && saved_day.is_some(),
            stopped,
            active,
            market_closed,
            morning_judgments: &morning_judgments,
        },
    )?;
    if market.zone() == crate::config::Zone::Us {
        // 미장 화면은 단계 시각 옆에 한국 시간을 함께 보인다.
        for step in &mut plan_steps {
            step.kst_time = parse_hm(&step.time).ok().map(|t| market.at(date, t).with_timezone(&kst()).format("%H:%M").to_string());
        }
    }
    let today_trades = today_trades(&today_rows, market.open().hour(), parse_hm(&settings.times.day_close)?.hour());
    let connection = Connection {
        system_ok: Some(active),
        broker_ok: active.then_some(broker_ok).flatten(),
        detail: last_error.map(str::to_owned),
    };
    Ok(DashboardDetails {
        metrics,
        daily_pnl,
        plan_steps,
        today_trades,
        recent_trades,
        connection,
    })
}

pub(crate) fn day_pnl_krw(day: &DayRecord) -> f64 {
    day.realized_pnl_krw + day.carryover_pnl_krw + day.overnight_pnl_krw
}

/// 체결이 없는 거래일의 사유. 체결이 있거나 휴장이면 None.
pub(crate) fn no_trade_reason(day: &DayRecord) -> Option<String> {
    if !day.fills.is_empty() {
        return None;
    }
    let afternoon = matches!(day.midday_outcome, Some(MiddayOutcome::Applied { .. }));
    Some(match (&day.plan.decision, day.exit_reason) {
        (Decision::Rest { reason: RestReason::NotTradingDay }, _) => return None,
        _ if afternoon => "진입 조건 미충족".into(),
        (Decision::Rest { reason: RestReason::LowShare { .. } }, _) => "판단 갈림".into(),
        (Decision::Rest { reason }, _) => rest_ko(reason),
        (_, Some(ExitReason::Invalidated)) => "판단 틀림 종료".into(),
        (_, Some(ExitReason::UserStop)) => "사용자 중지".into(),
        _ => "진입 조건 미충족".into(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PlanState {
    Done,
    Running,
    Stopped,
    Pending,
}

#[derive(Debug, Clone, Serialize)]
pub struct JudgmentPanel {
    pub decision_label: String,
    pub share: Option<f64>,
    pub models: Vec<ModelJudgment>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelJudgment {
    pub model_id: String,
    pub regime: Option<Regime>,
    pub confidence: Option<f64>,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanStep {
    pub key: &'static str,
    pub title: &'static str,
    pub time: String,
    pub state: PlanState,
    pub judgments: Option<JudgmentPanel>,
    /// 미장 단계 시각의 한국 시간
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kst_time: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HourlyTrades {
    pub hour: u32,
    pub buy: f64,
    pub sell: f64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TodayTrades {
    pub buy_count: usize,
    pub sell_count: usize,
    pub buy_amount: f64,
    pub sell_amount: f64,
    pub hourly: Vec<HourlyTrades>,
}

fn today_trades(rows: &[TradeRow], open_hour: u32, close_hour: u32) -> TodayTrades {
    let mut summary = TodayTrades {
        hourly: (open_hour..=close_hour)
            .map(|hour| HourlyTrades {
                hour,
                buy: 0.0,
                sell: 0.0,
            })
            .collect(),
        ..Default::default()
    };
    for row in rows {
        let bucket = row
            .at
            .hour()
            .checked_sub(open_hour)
            .and_then(|index| summary.hourly.get_mut(index as usize));
        match row.side {
            Side::Buy => {
                summary.buy_count += 1;
                summary.buy_amount += row.amount;
                if let Some(bucket) = bucket {
                    bucket.buy += row.amount;
                }
            }
            Side::Sell => {
                summary.sell_count += 1;
                summary.sell_amount += row.amount;
                if let Some(bucket) = bucket {
                    bucket.sell += row.amount;
                }
            }
        }
    }
    summary
}

struct PlanProgress<'a> {
    day: Option<&'a DayRecord>,
    saved: bool,
    stopped: bool,
    active: bool,
    market_closed: bool,
    morning_judgments: &'a [Judgment],
}

fn plan_steps(
    market: Market,
    times: &Times,
    now: NaiveTime,
    progress: PlanProgress<'_>,
) -> anyhow::Result<Vec<PlanStep>> {
    use PlanState::*;
    let PlanProgress {
        day,
        saved,
        stopped,
        active,
        market_closed,
        morning_judgments,
    } = progress;
    // AI 판정 시작은 앱이 아닌 Orca 자동화의 운영 시간이다.
    let judgment_at = market.judgment_start();
    let judge_deadline = parse_hm(&times.judge_deadline)?;
    let plan_at = parse_hm(&times.plan)?;
    let open_at = market.open();
    let midday_at = parse_hm(&times.midday_plan)?;
    let close_at = parse_hm(&times.force_close)?;
    let journal_at = parse_hm(&times.day_close)?;
    let morning = day.map_or(morning_judgments, |day| &day.judgments);
    let morning_decision = day.map(|day| &day.plan.decision);
    let morning_label = morning_decision
        .map(decision_label)
        .unwrap_or_else(|| "계획 확정 대기".into());
    let morning_panel = (!morning.is_empty() || day.is_some())
        .then(|| judgment_panel(morning_label, morning_decision, morning));
    let midday_outcome = day.and_then(|day| day.midday_outcome.as_ref());
    let midday_panel = midday_outcome.zip(day).map(|(outcome, day)| {
        let (label, decision) = match outcome {
            MiddayOutcome::Applied { decision, .. } => (decision_label(decision), Some(decision)),
            MiddayOutcome::KeptMorning { reason, vote } => (format!("오전 계획 유지 ({reason})"), vote.as_ref()),
            MiddayOutcome::Refused { reason } => (format!("재판단 적용 보류 ({reason})"), None),
            MiddayOutcome::Skipped { reason } => (format!("정오 재판단 건너뜀 ({reason})"), None),
        };
        judgment_panel(label, decision, &day.midday_judgments)
    });
    let effective_decision = match midday_outcome {
        Some(MiddayOutcome::Applied { decision, .. }) => Some(decision),
        _ => morning_decision,
    };
    let trade_stopped = stopped
        || day.is_some_and(|day| {
            matches!(
                day.exit_reason,
                Some(ExitReason::UserStop | ExitReason::DailyLossLimit | ExitReason::Invalidated)
            ) || (day.manual_resumes.is_empty()
                && matches!(effective_decision, Some(Decision::Rest { .. })))
        });

    let judgment = if market_closed {
        Stopped
    } else if !morning.is_empty() {
        if now >= judge_deadline || day.is_some() {
            Done
        } else {
            Running
        }
    } else if day.is_some() {
        Stopped
    } else if (judgment_at..judge_deadline).contains(&now) {
        Running
    } else {
        Pending
    };
    let plan = if market_closed {
        Stopped
    } else if day.is_some() {
        Done
    } else if active && (plan_at..open_at).contains(&now) {
        Running
    } else {
        Pending
    };
    let trade = if market_closed || trade_stopped {
        Stopped
    } else if day.is_none() || now < open_at {
        Pending
    } else if saved || now >= close_at {
        Done
    } else if active {
        Running
    } else {
        Stopped
    };
    let midday = match midday_outcome {
        Some(MiddayOutcome::Skipped { .. }) => Stopped,
        Some(_) => Done,
        None if market_closed || stopped => Stopped,
        None if active && day.is_some() && (midday_at..close_at).contains(&now) => Running,
        None => Pending,
    };
    let close = if market_closed {
        Stopped
    } else if saved {
        Done
    } else if active && day.is_some() && now >= close_at {
        Running
    } else {
        Pending
    };
    let journal = if saved {
        Done
    } else if market_closed {
        Stopped
    } else if active && day.is_some() && now >= journal_at {
        Running
    } else {
        Pending
    };
    Ok([
        (
            "judgment",
            "AI 시장 판단",
            judgment_at,
            judgment,
            morning_panel,
        ),
        ("plan", "오늘 계획 확정", plan_at, plan, None),
        ("trade", "장중 매매", open_at, trade, None),
        ("midday", "정오 재판단", midday_at, midday, midday_panel),
        ("close", "전량 정리", close_at, close, None),
        ("journal", "일지·채점", journal_at, journal, None),
    ]
    .into_iter()
    .map(|(key, title, time, state, judgments)| PlanStep {
        key,
        title,
        time: time.format("%H:%M").to_string(),
        state,
        judgments,
        kst_time: None,
    })
    .collect())
}

fn decision_label(decision: &Decision) -> String {
    match decision {
        Decision::Trade { regime, .. } => regime_ko(*regime).into(),
        Decision::Rest { reason } => format!("쉼 ({})", rest_ko(reason)),
    }
}

fn judgment_panel(
    decision_label: String,
    decision: Option<&Decision>,
    judgments: &[Judgment],
) -> JudgmentPanel {
    let share = match decision {
        Some(
            Decision::Trade { share, .. }
            | Decision::Rest {
                reason: RestReason::LowShare { share } | RestReason::SidewaysVote { share, .. },
            },
        ) => Some(*share),
        _ => None,
    };
    let models = judgments
        .iter()
        .map(|judgment| ModelJudgment {
            model_id: judgment.model_id.clone(),
            regime: judgment.regime,
            confidence: judgment.confidence,
            reasons: judgment.reasons.iter().take(4).cloned().collect(),
        })
        .collect();
    JudgmentPanel {
        decision_label,
        share,
        models,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::Fill;
    use crate::clock::parse_hm;
    use crate::config::Settings;
    use crate::journal::{self, MiddayOutcome};
    use crate::vote::Decision;
    use chrono::NaiveDate;

    #[test]
    fn no_trade_reason_by_cause() {
        let day = |f: &dyn Fn(&mut DayRecord)| {
            let mut d = journal::tests::record(NaiveDate::from_ymd_opt(2026, 12, 2).unwrap(), None, vec![]);
            f(&mut d);
            no_trade_reason(&d)
        };
        let rest = |r: RestReason| move |d: &mut DayRecord| d.plan.decision = Decision::Rest { reason: r.clone() };
        assert_eq!(day(&rest(RestReason::LowShare { share: 0.5 })).as_deref(), Some("판단 갈림"));
        assert_eq!(day(&rest(RestReason::DataError)).as_deref(), Some("데이터 오류"));
        assert_eq!(day(&rest(RestReason::NotTradingDay)), None, "휴장일은 세지 않는다");
        assert_eq!(day(&|d| d.exit_reason = Some(ExitReason::Invalidated)).as_deref(), Some("판단 틀림 종료"));
        assert_eq!(day(&|d| d.exit_reason = Some(ExitReason::UserStop)).as_deref(), Some("사용자 중지"));
        assert_eq!(day(&|d| d.exit_reason = Some(ExitReason::ForceClose)).as_deref(), Some("진입 조건 미충족"));
        // 오전에 끊겼어도 정오에 오후 계획이 적용됐다면 오후 진입 조건을 못 맞춘 것이다
        assert_eq!(
            day(&|d| {
                d.exit_reason = Some(ExitReason::Invalidated);
                d.midday_outcome = Some(MiddayOutcome::Applied { decision: d.plan.decision.clone(), instrument: None });
            })
            .as_deref(),
            Some("진입 조건 미충족")
        );
        let traded = day(&|d| d.fills.push(Fill { side: crate::broker::Side::Buy, code: "069500".into(), qty: 1.into(), price: 1.0, time: parse_hm("09:05").unwrap() }));
        assert_eq!(traded, None);
    }

    #[test]
    fn plan_steps_states_by_time_and_outcome() {
        let times = Settings::default().times;
        let date = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let mut record = journal::tests::record(date, None, vec![]);
        let step = |at, record: &DayRecord, stopped, key| {
            plan_steps(
                Market::Kr,
                &times,
                parse_hm(at).unwrap(),
                PlanProgress {
                    day: Some(record),
                    saved: false,
                    stopped,
                    active: true,
                    market_closed: false,
                    morning_judgments: &[],
                },
            )
            .unwrap()
            .into_iter()
            .find(|step| step.key == key)
            .expect("계획 단계 존재")
        };
        assert_eq!(
            step("11:00", &record, false, "midday").state,
            PlanState::Pending
        );
        let kept = MiddayOutcome::KeptMorning {
            reason: "유효한 정오 판단 없음".into(),
            vote: None,
        };
        record.midday_outcome = Some(kept);
        let midday = step("13:00", &record, false, "midday");
        assert_eq!(midday.state, PlanState::Done);
        assert!(midday
            .judgments
            .unwrap()
            .decision_label
            .contains("오전 계획 유지"));
        record.midday_outcome = Some(MiddayOutcome::Applied {
            instrument: None,
            decision: Decision::Trade {
                regime: Regime::Sideways,
                share: 0.75,
                voters: vec![],
            },
        });
        assert_eq!(
            step("13:00", &record, false, "midday")
                .judgments
                .unwrap()
                .share,
            Some(0.75)
        );
        assert_eq!(
            step("13:00", &record, true, "trade").state,
            PlanState::Stopped
        );
    }

    #[test]
    fn hourly_trades_bucketed() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let mut record = journal::tests::record(date, None, vec![]);
        record.fills = [
            (Side::Buy, "09:05", 1, 100.0),
            (Side::Buy, "09:59", 2, 100.0),
            (Side::Sell, "15:15", 3, 110.0),
        ]
        .into_iter()
        .map(|(side, at, qty, price)| Fill {
            side,
            code: "069500".into(),
            qty: qty.into(),
            price,
            time: parse_hm(at).unwrap(),
        })
        .collect();
        let result = today_trades(&journal::trades_for_day(&record, 0.00015), 9, 15);
        assert_eq!(
            (
                result.buy_count,
                result.sell_count,
                result.buy_amount,
                result.sell_amount
            ),
            (2, 1, 300.0, 330.0)
        );
        assert_eq!(result.hourly.len(), 7);
        assert_eq!(
            result.hourly[0],
            HourlyTrades {
                hour: 9,
                buy: 300.0,
                sell: 0.0
            }
        );
        assert_eq!(
            result.hourly[1],
            HourlyTrades {
                hour: 10,
                buy: 0.0,
                sell: 0.0
            }
        );
        assert_eq!(
            result.hourly[6],
            HourlyTrades {
                hour: 15,
                buy: 0.0,
                sell: 330.0
            }
        );
    }

    #[test]
    fn finishing_during_read_keeps_all_fills_and_live_progress() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let mut live = journal::tests::record(date, None, vec![]);
        live.fills.push(Fill {
            side: Side::Buy,
            code: "069500".into(),
            qty: 2.into(),
            price: 100.0,
            time: parse_hm("09:05").unwrap(),
        });
        live.realized_pnl_krw = 0.0;
        let mut saved = live.clone();
        saved.fills.push(Fill {
            side: Side::Sell,
            code: "069500".into(),
            qty: 2.into(),
            price: 110.0,
            time: parse_hm("10:15").unwrap(),
        });
        saved.realized_pnl_krw = 20.0;
        saved.exit_reason = Some(ExitReason::UserStop);
        let now = date
            .and_time(parse_hm("13:00").unwrap())
            .and_local_timezone(kst())
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let view = build(DashboardInput {
            settings: &Settings::default(),
            records: &[saved],
            live_day: Some(&live),
            balance: None,
            chart: None,
            engine: &EngineStatus::Running,
            state: &RuntimeState::default(),
            now,
            mode: TradingMode::Paper,
            broker_ok: Some(true),
            last_error: None,
            shared_dir: dir.path(),
        })
        .unwrap();

        assert_eq!(view.metrics.today_realized, Some(20.0));
        assert_eq!(
            (view.today_trades.buy_count, view.today_trades.sell_count),
            (1, 1)
        );
        assert_eq!(view.recent_trades.len(), 2);
        assert_eq!(view.plan_steps[2].state, PlanState::Running);
    }

    #[test]
    fn month_target_follows_selected_engine() {
        let mut settings = Settings::default();
        settings.engines.live.monthly_target_pct = 2.0;
        settings.engines.paper.monthly_target_pct = 0.0;
        let dir = tempfile::tempdir().unwrap();
        let target = |mode| {
            build(DashboardInput {
                settings: &settings.for_engine(Market::Kr, mode),
                records: &[],
                live_day: None,
                balance: None,
                chart: None,
                engine: &EngineStatus::Running,
                state: &RuntimeState::default(),
                now: NaiveDate::from_ymd_opt(2026, 12, 2).unwrap().and_time(parse_hm("13:00").unwrap()).and_local_timezone(kst()).unwrap(),
                mode,
                broker_ok: None,
                last_error: None,
                shared_dir: dir.path(),
            })
            .unwrap()
            .metrics
            .month_target_pct
        };
        assert_eq!(target(TradingMode::Live), Some(2.0));
        assert_eq!(target(TradingMode::Paper), None, "목표 0은 표시하지 않는다");
    }

    #[test]
    fn recent_trades_borrow_chart_name_when_settings_lack_it() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let mut live = journal::tests::record(date, None, vec![]);
        live.fills.push(Fill { side: Side::Buy, code: "069500".into(), qty: 2.into(), price: 100.0, time: parse_hm("09:05").unwrap() });
        let mut settings = Settings::default();
        settings.mapping.sideways.name.clear();
        let chart = ChartView { code: "069500".into(), name: "KODEX 200".into(), updated_at: parse_hm("09:05").unwrap(), bars: vec![], lines: vec![], fills: vec![] };
        let dir = tempfile::tempdir().unwrap();
        let view = build(DashboardInput {
            settings: &settings,
            records: &[],
            live_day: Some(&live),
            balance: None,
            chart: Some(&chart),
            engine: &EngineStatus::Running,
            state: &RuntimeState::default(),
            now: date.and_time(parse_hm("13:00").unwrap()).and_local_timezone(kst()).unwrap(),
            mode: TradingMode::Paper,
            broker_ok: Some(true),
            last_error: None,
            shared_dir: dir.path(),
        })
        .unwrap();
        assert_eq!(view.recent_trades[0].name, "KODEX 200");
    }
}
