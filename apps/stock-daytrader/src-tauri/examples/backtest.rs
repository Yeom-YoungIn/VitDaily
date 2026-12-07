//! 저장된 1년치 분봉으로 손절·트레일링·진입 방식·횡보 밴드 조합을 비교한다.
//! 실행: cargo run --release --example backtest -- [history 폴더] > result.csv
//! AI 판단은 과거로 시험할 수 없으므로 매일 상승·하락·횡보를 각각 가정해 돌리고, 실제 장세와 맞았는지로 나눠 집계한다.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use chrono::NaiveDate;
use serde::Deserialize;
use stock_daytrader_lib::backtest::{simulate_day, DayInput};
use stock_daytrader_lib::config::{load_settings, Instrument, Market, RiskSettings, Settings, TradingMode};
use stock_daytrader_lib::judgment::Regime;
use stock_daytrader_lib::scoring::actual_regime;
use stock_daytrader_lib::storage::data_dir;
use stock_daytrader_lib::strategy::{Bar, StrategyKind};

const INDEX_PROXY: &str = "069500";
const BUDGET_KRW: u64 = 1_000_000;
/// 장세별로 돌릴 (장세, 종목, 배수). 상품 정보라 설정이 아니라 여기에 둔다.
const PRODUCTS: [(Regime, &str, u8); 5] = [(Regime::Up, "069500", 1), (Regime::Up, "122630", 2), (Regime::Down, "114800", 1), (Regime::Down, "252670", 2), (Regime::Sideways, "069500", 1)];

#[derive(Deserialize)]
struct IndexDay {
    date: NaiveDate,
    open: f64,
    close: f64,
}

#[derive(Default)]
struct Stats {
    days: u32,
    traded: u32,
    wins: u32,
    total: f64,
    worst: f64,
}

impl Stats {
    fn add(&mut self, pnl: f64, traded: bool) {
        self.worst = if self.days == 0 { pnl } else { self.worst.min(pnl) };
        self.days += 1;
        self.total += pnl;
        if traded {
            self.traded += 1;
            self.wins += u32::from(pnl > 0.0);
        }
    }
}

fn load_bars(dir: &std::path::Path, code: &str) -> Option<Vec<Bar>> {
    let text = std::fs::read_to_string(dir.join(format!("{code}.json"))).ok()?;
    serde_json::from_str(&text).ok()
}

/// 가정한 장세가 실제와 어떤 관계인지
fn group(assumed: Regime, actual: Regime) -> &'static str {
    match (assumed, actual) {
        (a, b) if a == b => "맞음",
        (Regime::Sideways, _) => "틀림(횡보 가정·방향장)",
        (_, Regime::Sideways) => "틀림(방향 가정·횡보장)",
        _ => "틀림(반대 방향)",
    }
}

/// 모든 계획에서 같은 날짜를 비교한다. 자료가 없는 날짜는 무거래(0원)로 세지 않는다.
fn payoff_table(history: &std::path::Path, settings: &Settings, matrix: bool) -> anyhow::Result<()> {
    let daily: Vec<IndexDay> = serde_json::from_slice(&std::fs::read(history.join("kospi200_daily.json"))?)?;
    let plans = [(Regime::Up, &settings.mapping.up), (Regime::Down, &settings.mapping.down),
                 (Regime::Sideways, &settings.mapping.sideways)];
    let mut totals = BTreeMap::new();
    if !matrix {
        println!("date,actual,up,down,sideways,rest,matched,best");
    }
    let mut daily = daily;
    daily.sort_by_key(|day| day.date);
    for day in daily {
        let dir = history.join(day.date.to_string());
        let codes: BTreeSet<_> = plans.iter().map(|(_, instrument)| instrument.code.as_str()).chain([INDEX_PROXY]).collect();
        let mut bars = BTreeMap::new();
        for code in codes {
            if let Some(series) = load_bars(&dir, code).filter(|s| !s.is_empty()) {
                bars.insert(code, series);
            } else {
                eprintln!("{} 제외: {code} 분봉 없음 또는 형식 오류", day.date);
                break;
            }
        }
        if !bars.contains_key(INDEX_PROXY) || !plans.iter().all(|(_, instrument)| bars.contains_key(instrument.code.as_str())) {
            continue;
        }
        let actual = actual_regime(day.open, day.close, settings.scoring.regime_threshold_pct);
        let mut pnl = [0.0; 3];
        let mut matched = 0.0;
        for (i, (regime, instrument)) in plans.iter().enumerate() {
            let input = DayInput { date: day.date, regime: *regime, instrument: (*instrument).clone(),
                bars: &bars[instrument.code.as_str()], index: &bars[INDEX_PROXY], budget_krw: BUDGET_KRW };
            let result = simulate_day(&input, &settings.risk, &settings.times, settings.fee_rate, settings.backtest_slippage_pct)?;
            pnl[i] = result.pnl;
            if *regime == actual {
                matched = result.pnl;
            }
            totals.entry((actual, *regime)).or_insert_with(Stats::default).add(result.pnl, !result.fills.is_empty());
        }
        if !matrix {
            let [up, down, sideways] = pnl;
            let best = pnl.into_iter().fold(0.0, f64::max);
            println!("{},{actual:?},{up:.2},{down:.2},{sideways:.2},0,{matched:.2},{best:.2}", day.date);
        }
    }
    if matrix {
        println!("actual,plan,days,traded,total_net_krw");
        for actual in [Regime::Up, Regime::Down, Regime::Sideways] {
            for (plan, _) in plans {
                let stats = totals.entry((actual, plan)).or_default();
                println!("{actual:?},{plan:?},{},{},{:.2}", stats.days, stats.traded, stats.total);
            }
            println!("{actual:?},Rest,{},0,0", totals[&(actual, Regime::Up)].days);
        }
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let dir = data_dir();
    let history = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| dir.join("history"));
    // 백테스트는 국장 모의 엔진의 위험 설정을 기준으로 한다.
    let settings = load_settings(&dir)?.for_engine(Market::Kr, TradingMode::Paper);
    if let Some(flag @ ("--daily" | "--matrix")) = std::env::args().nth(1).as_deref() {
        let path = std::env::args_os().nth(2).map(PathBuf::from).unwrap_or_else(|| dir.join("history"));
        return payoff_table(&path, &settings, flag == "--matrix");
    }
    let index_days: BTreeMap<NaiveDate, IndexDay> = std::fs::read_to_string(history.join("kospi200_daily.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<IndexDay>>(&t).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|d| (d.date, d))
        .collect();

    let codes: BTreeSet<_> = PRODUCTS.iter().map(|&(_, code, _)| code).filter(|&code| code != INDEX_PROXY).collect();

    // 날짜별 (실제 장세, 지수 대용 분봉, 나머지 종목 분봉)
    let mut days = Vec::new();
    let mut dates: Vec<_> = std::fs::read_dir(&history)?.flatten().filter_map(|e| e.file_name().to_str()?.parse::<NaiveDate>().ok()).collect();
    dates.sort();
    for date in dates {
        let d = history.join(date.to_string());
        let Some(index) = load_bars(&d, INDEX_PROXY) else { continue };
        let (open, close) = index_days.get(&date).map_or((index[0].open, index[index.len() - 1].close), |i| (i.open, i.close));
        let actual = actual_regime(open, close, settings.scoring.regime_threshold_pct);
        let bars: BTreeMap<_, _> = codes.iter().filter_map(|&code| Some((code, load_bars(&d, code)?))).collect();
        days.push((date, actual, index, bars));
    }
    eprintln!("슬리피지 가정: 한쪽 체결당 {}%", settings.backtest_slippage_pct);
    eprintln!("거래일 {}일 ({} 실제 장세 지수 일봉)", days.len(), if index_days.is_empty() { "069500 시가·종가로 대신한" } else { "KOSPI200" });

    let mut configs: Vec<(String, Regime, StrategyKind, RiskSettings)> = Vec::new();
    for regime in [Regime::Up, Regime::Down] {
        for (entry, kind) in [("즉시", StrategyKind::OpenEntry), ("돌파15", StrategyKind::OpeningRangeBreakout { minutes: 15 }), ("돌파30", StrategyKind::OpeningRangeBreakout { minutes: 30 })] {
            for stop in [1.0, 1.5, 2.0, 3.0] {
                for (start, trail) in [(999.0, 1.0), (1.0, 0.5), (1.0, 1.0), (2.0, 0.5), (2.0, 1.0), (2.0, 2.0), (3.0, 1.0), (3.0, 2.0)] {
                    let risk = RiskSettings { per_trade_stop_pct: stop, trailing_start_pct: start, trailing_pct: trail, ..settings.risk.clone() };
                    let trailing = if start > 100.0 { "없음".to_string() } else { format!("+{start}%/-{trail}%") };
                    configs.push((format!("{entry},손절{stop}%,트레일링{trailing}"), regime, kind.clone(), risk));
                }
            }
        }
    }
    for band in [0.2, 0.3, 0.4, 0.5, 0.6] {
        for stop in [1.0, 1.5, 2.0] {
            let risk = RiskSettings { per_trade_stop_pct: stop, ..settings.risk.clone() };
            configs.push((format!("밴드{band}%,손절{stop}%"), Regime::Sideways, StrategyKind::RangeRevert { band_pct: band }, risk));
        }
    }

    println!("가정장세,종목,배수,설정,구분,일수,거래일,승률%,총손익,수익률%,일평균,최악일");
    for (label, regime, kind, risk) in &configs {
        for &(_, code, multiple) in PRODUCTS.iter().filter(|(r, _, _)| r == regime) {
            let mut stats: BTreeMap<&str, Stats> = BTreeMap::new();
            for (date, actual, index, bars) in &days {
                let Some(b) = (if code == INDEX_PROXY { Some(index) } else { bars.get(code) }) else { continue };
                let input = DayInput {
                    date: *date,
                    regime: *regime,
                    instrument: Instrument { code: code.to_string(), name: String::new(), strategy: kind.clone() },
                    bars: b,
                    index,
                    budget_krw: BUDGET_KRW,
                };
                let r = simulate_day(&input, risk, &settings.times, settings.fee_rate, settings.backtest_slippage_pct)?;
                let traded = !r.fills.is_empty();
                stats.entry(group(*regime, *actual)).or_default().add(r.pnl, traded);
                stats.entry("전체").or_default().add(r.pnl, traded);
            }
            for (g, s) in stats {
                let win = if s.traded == 0 { 0.0 } else { s.wins as f64 * 100.0 / s.traded as f64 };
                let days = s.days.max(1) as f64;
                let ret = s.total / BUDGET_KRW as f64 / days * 100.0;
                println!("{regime:?},{code},{multiple},\"{label}\",{g},{},{},{win:.0},{:.0},{ret:.3},{:.0},{:.0}", s.days, s.traded, s.total, s.total / days, s.worst);
            }
        }
    }
    Ok(())
}
