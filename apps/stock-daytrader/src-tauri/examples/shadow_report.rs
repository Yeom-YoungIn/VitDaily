//! 국내 모의·실전 일지를 읽어 회고 화면과 같은 비교 결과를 JSON Lines로 출력한다.
use stock_daytrader_lib::{
    config::{load_settings, Market, TradingMode},
    journal, retro,
    storage::{data_dir, read_json},
    strategy::Bar,
};
fn main() -> anyhow::Result<()> {
    let root = data_dir();
    let cfg = load_settings(&root)?;
    for (dir, mode) in [("paper", TradingMode::Paper), ("live", TradingMode::Live)] {
        let s = cfg.for_engine(Market::Kr, mode);
        for day in journal::load_all(&root.join(dir))? {
            let base = root.join(dir).join("bars").join(day.date.to_string());
            let mut bars = std::collections::BTreeMap::new();
            for code in retro::retro_codes(&day, &s.mapping, &s.times) {
                let data: Vec<Bar> =
                    read_json(&base.join(format!("{code}.json")))?.unwrap_or_default();
                bars.insert(code, data);
            }
            let index: Vec<Bar> = read_json(&base.join("kospi200.json"))?.unwrap_or_default();
            let r = retro::compute(
                Market::Kr,
                &day,
                &bars,
                &index,
                &[],
                &s.mapping,
                &s.risk,
                &s.times,
                s.fee_rate,
                s.backtest_slippage_pct,
            );
            println!(
                "{}",
                serde_json::json!({"mode":dir,"date":day.date,"shadow":r.shadow})
            );
        }
    }
    Ok(())
}
