//! KR paper-only historical comparison. Emits one paired observation per policy and date.
use anyhow::{ensure, Result};
use chrono::{NaiveDate, NaiveTime};
use std::collections::{BTreeMap, BTreeSet};
use stock_daytrader_lib::{
    backtest::{simulate_day, DayInput},
    broker::{Fill, Side},
    config::{load_settings, Market, Settings, TradingMode},
    judgment::Regime,
    risk::DayTimes,
    runtime::{midday_eligible, StartupMode},
    scoring::actual_regime,
    session::{Action, DayPlan, DaySession},
    storage::data_dir,
    strategy::Bar,
    vote::{Decision, RestReason},
};

type Series = BTreeMap<String, BTreeMap<NaiveTime, Bar>>;

fn plan(s: &Settings, date: NaiveDate, regime: Option<Regime>) -> DayPlan {
    let instrument = regime.map(|r| match r {
        Regime::Up => s.mapping.up.clone(),
        Regime::Down => s.mapping.down.clone(),
        Regime::Sideways => s.mapping.sideways.clone(),
    });
    let decision = regime.map_or(
        Decision::Rest {
            reason: RestReason::NoJudgments,
        },
        |regime| Decision::Trade {
            regime,
            share: 1.,
            voters: vec![],
        },
    );
    DayPlan {
        date,
        decision,
        instrument,
        budget_krw: s.daily_budget_krw,
        fractional: false,
    }
}

fn replay(
    s: &Settings,
    bars: &Series,
    morning: DayPlan,
    replacement: Option<DayPlan>,
    noon: NaiveTime,
) -> Result<(bool, f64)> {
    let times = DayTimes::from(&s.times)?;
    let index = &bars["069500"];
    let index_open = index
        .values()
        .next()
        .filter(|b| b.time < times.entry_start)
        .map_or(0., |b| b.open);
    let mut session = DaySession::new(morning.clone(), s.risk.clone(), times, false);
    let mut pending = Vec::<Action>::new();
    let mut fees = 0.;
    let mut baseline = 0.;
    let mut held = false;
    let times: BTreeSet<_> = bars.values().flat_map(|b| b.keys().copied()).collect();
    for t in times {
        let mut waiting = vec![];
        for action in pending.drain(..) {
            let (code, qty, side) = match &action {
                Action::BuyAmount { .. } => anyhow::bail!("정수 주문 백테스트에서 금액 주문 발생"),
                Action::Buy { code, qty } => (code, (*qty).into(), Side::Buy),
                Action::Sell { code, qty, .. } => (code, *qty, Side::Sell),
            };
            let Some(bar) = bars[code].get(&t) else {
                waiting.push(action);
                continue;
            };
            let slip = s.backtest_slippage_pct / 100.;
            let price = bar.open
                * if side == Side::Buy {
                    1. + slip
                } else {
                    1. - slip
                };
            fees += s.fee_rate * qty.shares() * price;
            ensure!(session.on_fill(&Fill {
                code: code.clone(),
                qty,
                side,
                price,
                time: t
            }));
        }
        pending = waiting;
        let index_last = index.range(..=t).next_back().map_or(0., |(_, b)| b.close);
        let feed = session
            .plan()
            .instrument
            .as_ref()
            .map_or("069500", |i| &i.code);
        if let Some(bar) = bars[feed].get(&t) {
            pending.extend(session.on_bar(bar, index_open, index_last));
        }
        if t == noon {
            held = session.holding().is_some();
            baseline = session.realized_pnl() - fees
                + session.holding().map_or(0., |(c, h)| {
                    (bars[c][&t].close - h.entry_price) * h.qty.shares()
                });
            if let Some(next) = &replacement {
                if midday_eligible(
                    session.ended(),
                    &morning.decision,
                    StartupMode::Normal,
                    false,
                    false,
                    session.realized_pnl(),
                    s.risk.daily_loss_pct / 100. * s.daily_budget_krw as f64,
                )
                .is_ok()
                {
                    pending.extend(
                        session
                            .replan(next.clone(), t)
                            .expect("different regime, eligible session"),
                    );
                }
            }
        }
    }
    ensure!(
        pending.is_empty() && session.holding().is_none(),
        "incomplete final fill"
    );
    let pnl = session.realized_pnl() - fees;
    if replacement.is_none() {
        if let Decision::Trade { regime, .. } = morning.decision {
            let instrument = morning.instrument.unwrap();
            let series: Vec<_> = bars[&instrument.code].values().cloned().collect();
            let proxy: Vec<_> = index.values().cloned().collect();
            let reference = simulate_day(
                &DayInput {
                    date: morning.date,
                    regime,
                    instrument,
                    bars: &series,
                    index: &proxy,
                    budget_krw: s.daily_budget_krw,
                },
                &s.risk,
                &s.times,
                s.fee_rate,
                s.backtest_slippage_pct,
            )?;
            ensure!((reference.pnl - pnl).abs() < 0.001, "baseline mismatch");
        }
    }
    Ok((held, pnl - baseline))
}

fn main() -> Result<()> {
    let root = data_dir();
    let s = load_settings(&root)?.for_engine(Market::Kr, TradingMode::Paper);
    let history = root.join("history");
    let noon = NaiveTime::parse_from_str(&s.times.midday_plan, "%H:%M")?;
    let mut dates: Vec<NaiveDate> = std::fs::read_dir(&history)?
        .filter_map(|d| d.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    dates.sort();
    let split = dates.len() * 2 / 3;
    println!("date,period,actual,morning,held,policy,afternoon_net_krw");
    for (n, date) in dates.into_iter().enumerate() {
        let mut bars = Series::new();
        for code in [
            "069500",
            &s.mapping.up.code,
            &s.mapping.down.code,
            &s.mapping.sideways.code,
        ] {
            let values: Vec<Bar> = serde_json::from_slice(&std::fs::read(
                history.join(date.to_string()).join(format!("{code}.json")),
            )?)?;
            bars.insert(
                code.into(),
                values.into_iter().map(|b| (b.time, b)).collect(),
            );
        }
        let close = NaiveTime::from_hms_opt(15, 30, 0).unwrap();
        if !bars
            .values()
            .all(|b| b.contains_key(&noon) && b.keys().next_back() == Some(&close))
        {
            eprintln!("Excluded {date}: missing decision mark or regular close");
            continue;
        }
        let actual = actual_regime(
            bars["069500"][&noon].close,
            bars["069500"][&close].close,
            s.scoring.regime_threshold_pct,
        );
        for direction in [Regime::Up, Regime::Down] {
            let am = plan(&s, date, Some(direction));
            let rest = plan(&s, date, None);
            for (name, start, next) in [
                ("keep", am.clone(), None),
                ("exit", am.clone(), Some(rest.clone())),
                (
                    "switch",
                    am.clone(),
                    Some(plan(&s, date, Some(Regime::Sideways))),
                ),
                ("resume", rest, Some(am)),
            ] {
                let (held, net) = replay(&s, &bars, start, next, noon)?;
                println!(
                    "{date},{},{actual:?},{direction:?},{held},{name},{net:.6}",
                    if n < split { "early" } else { "late" }
                );
            }
        }
    }
    Ok(())
}
