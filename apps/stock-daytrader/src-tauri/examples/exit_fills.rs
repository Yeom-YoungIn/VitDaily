//! 국장 실전 설정·돌파15로 매일 상승(069500)·하락(114800)을 가정해 재생한 체결을 JSON 줄로 낸다.
//! 조기 매도 백테스트(research/early_exit.py)의 기준선이다.
//! 실행: cargo run --release --example exit_fills -- <슬리피지%> > fills.jsonl

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::Deserialize;
use stock_daytrader_lib::backtest::{simulate_day, DayInput};
use stock_daytrader_lib::config::{load_settings, Instrument, Market, TradingMode};
use stock_daytrader_lib::judgment::Regime;
use stock_daytrader_lib::scoring::actual_regime;
use stock_daytrader_lib::storage::data_dir;
use stock_daytrader_lib::strategy::{Bar, StrategyKind};

const INDEX_PROXY: &str = "069500";
const BUDGET_KRW: u64 = 620_000;
const PLANS: [(Regime, &str); 2] = [(Regime::Up, "069500"), (Regime::Down, "114800")];

#[derive(Deserialize)]
struct IndexDay {
    date: NaiveDate,
    open: f64,
    close: f64,
}

fn load_bars(dir: &std::path::Path, code: &str) -> Option<Vec<Bar>> {
    serde_json::from_str(&std::fs::read_to_string(dir.join(format!("{code}.json"))).ok()?).ok()
}

fn main() -> anyhow::Result<()> {
    let slippage: f64 = std::env::args().nth(1).expect("슬리피지% 인자").parse()?;
    let dir = data_dir();
    let history = dir.join("history");
    let settings = load_settings(&dir)?.for_engine(Market::Kr, TradingMode::Live);
    eprintln!("risk={:?} fee={}", settings.risk, settings.fee_rate);
    let index_days: BTreeMap<NaiveDate, IndexDay> =
        serde_json::from_slice::<Vec<IndexDay>>(&std::fs::read(history.join("kospi200_daily.json"))?)?.into_iter().map(|d| (d.date, d)).collect();
    let mut dates: Vec<_> = std::fs::read_dir(&history)?.flatten().filter_map(|e| e.file_name().to_str()?.parse::<NaiveDate>().ok()).collect();
    dates.sort();
    for date in dates {
        let d = history.join(date.to_string());
        let (Some(index), Some(day)) = (load_bars(&d, INDEX_PROXY), index_days.get(&date)) else { continue };
        let actual = actual_regime(day.open, day.close, settings.scoring.regime_threshold_pct);
        for (regime, code) in PLANS {
            let Some(bars) = load_bars(&d, code) else { continue };
            let input = DayInput {
                date,
                regime,
                instrument: Instrument { code: code.into(), name: String::new(), strategy: StrategyKind::OpeningRangeBreakout { minutes: 15 } },
                bars: &bars,
                index: &index,
                budget_krw: BUDGET_KRW,
            };
            let r = simulate_day(&input, &settings.risk, &settings.times, settings.fee_rate, slippage)?;
            let line = serde_json::json!({"date": date, "regime": regime, "actual": actual, "code": code,
                "pnl": r.pnl, "exit": r.exit, "fills": r.fills, "fee_rate": settings.fee_rate});
            println!("{line}");
        }
    }
    Ok(())
}
