use crate::broker::{Balance, Broker, Fill, MinuteBars, Position, Rejected, Side};
use crate::config::{self, Market, Settings};
use crate::quantity::Quantity;
use crate::strategy::Bar;
use crate::toss::{self, TossQuotes};
use crate::upbit::UpbitClient;
use chrono::{NaiveDate, NaiveTime, Timelike};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};
use tokio::sync::Mutex;

#[derive(Clone, Default, Serialize, Deserialize)]
struct Lot {
    qty: Quantity,
    cost: f64,
    fractional: bool,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Book {
    cash_usd: f64,
    lots: BTreeMap<String, Lot>,
    fills: Vec<(String, NaiveDate, Fill)>,
}

impl Book {
    fn trade(&mut self, code: &str, side: Side, qty: Quantity, price: f64, fee: f64, fractional: bool) -> anyhow::Result<()> {
        let amount = qty.shares() * price;
        if !amount.is_finite() || amount <= 0.0 {
            return Err(Rejected("가상 주문 금액 오류".into()).into());
        }
        match side {
            Side::Buy => {
                let debit = amount * (1.0 + fee);
                if debit > self.cash_usd {
                    return Err(Rejected("insufficient-buying-power: 가상 달러 부족".into()).into());
                }
                self.cash_usd -= debit;
                let lot = self.lots.entry(code.into()).or_default();
                lot.cost += amount;
                lot.qty += qty;
                lot.fractional |= fractional;
            }
            Side::Sell => {
                let lot = self
                    .lots
                    .get_mut(code)
                    .filter(|l| l.qty >= qty)
                    .ok_or_else(|| Rejected("가상 보유 수량 부족".into()))?;
                lot.cost -= lot.cost * qty.shares() / lot.qty.shares();
                lot.qty -= qty;
                if lot.qty == 0 {
                    self.lots.remove(code);
                }
                self.cash_usd += amount * (1.0 - fee);
            }
        }
        Ok(())
    }
}

pub struct PaperToss {
    quotes: TossQuotes,
    market: Market,
    index_code: String,
    upbit: Option<UpbitClient>,
    ledger: PathBuf,
    book: Mutex<Book>,
    fee: f64,
    offset: f64,
}

enum Order {
    Shares(Quantity),
    Dollars(u64),
    FractionalSell(Quantity),
}

impl PaperToss {
    pub fn new(quotes: TossQuotes, market: Market, dir: PathBuf, s: &Settings) -> anyhow::Result<Self> {
        let ledger = dir.join("paper_ledger.json");
        let (account, upbit) = match market {
            Market::Us => (&s.us_paper, None),
            Market::BtcUs => (&s.btc_us_paper, Some(UpbitClient::new(None, market, dir)?)),
            _ => anyhow::bail!("달러 모의 전용"),
        };
        let book = crate::storage::read_json(&ledger)?.unwrap_or(Book {
            cash_usd: account.cash_usd,
            ..Default::default()
        });
        Ok(Self {
            quotes,
            market,
            index_code: s.us.paper_index_code.clone(),
            upbit,
            ledger,
            book: Mutex::new(book),
            fee: account.fee_rate,
            offset: s.us.limit_offset_pct,
        })
    }

    async fn execute(&self, code: &str, side: Side, order: Order, close: NaiveTime) -> anyhow::Result<String> {
        let price = self
            .quotes
            .price(code)
            .await
            .map_err(|e| Rejected(format!("현재가 조회 실패: {e:#}")))?;
        let mut book = self.book.lock().await;
        let now = self.market.now();
        let fractional = !matches!(order, Order::Shares(_)) || side == Side::Sell && book.lots.get(code).is_some_and(|l| l.fractional);
        if fractional {
            if now.time() < self.market.open() || now.time() >= close.min(config::fractional_deadline()) {
                return Err(Rejected("소수점 주문 시간 종료".into()).into());
            }
        } else {
            // 지정가는 실전과 같은 규칙으로 산출하되 체결 여부는 시뮬레이션하지 않는다.
            toss::limit_price(side, price, self.offset).map_err(|e| Rejected(e.to_string()))?;
        }
        let qty = match order {
            Order::Shares(q) | Order::FractionalSell(q) => q,
            Order::Dollars(cents) => dollar_qty(cents, book.cash_usd, self.fee, price)?,
        };
        let mut next = book.clone();
        next.trade(code, side, qty, price, self.fee, fractional)?;
        let id = format!("paper-{}", uuid::Uuid::new_v4());
        next.fills.retain(|(_, d, _)| *d == now.date_naive());
        next.fills.push((
            id.clone(),
            now.date_naive(),
            Fill {
                side,
                code: code.into(),
                qty,
                price,
                time: now.time().with_nanosecond(0).unwrap_or(now.time()),
            },
        ));
        crate::storage::write_json_atomic(&self.ledger, &next).map_err(|e| Rejected(format!("가상 장부 저장 실패: {e:#}")))?;
        *book = next;
        Ok(id)
    }
}

/// 수수료까지 가상 달러 안에 들도록 금액을 줄인다(`paper_upbit`과 같은 규칙).
fn dollar_qty(cents: u64, cash: f64, fee: f64, price: f64) -> anyhow::Result<Quantity> {
    let cents = (cents as f64).min((cash * 100.0 / (1.0 + fee)).floor());
    let units = (cents * 1e6 / price).floor() as u128;
    Ok(format!("{}.{:08}", units / 100_000_000, units % 100_000_000)
        .parse()
        .map_err(|e: &str| Rejected(e.into()))?)
}

impl Broker for PaperToss {
    async fn is_trading_day(&self, date: NaiveDate) -> anyhow::Result<bool> {
        toss::parse_trading_day(&self.quotes.calendar(date).await?, date, self.market)
    }
    async fn regular_end(&self, date: NaiveDate) -> anyhow::Result<Option<NaiveTime>> {
        toss::parse_regular_end(&self.quotes.calendar(date).await?, date, self.market)
    }
    async fn minute_bars(&self, code: &str) -> anyhow::Result<MinuteBars> {
        Ok(MinuteBars {
            name: String::new(),
            bars: self.quotes.bars(self.market, code, None).await?,
        })
    }
    async fn minute_bars_at(&self, code: &str, end: NaiveTime) -> anyhow::Result<MinuteBars> {
        Ok(MinuteBars {
            name: String::new(),
            bars: self.quotes.bars(self.market, code, Some(end)).await?,
        })
    }
    async fn index_minute_bars(&self) -> anyhow::Result<Vec<Bar>> {
        match &self.upbit {
            Some(u) => u.btc_bars().await,
            None => self.quotes.bars(self.market, &self.index_code, None).await,
        }
    }
    async fn last_price(&self, code: &str) -> anyhow::Result<f64> {
        self.quotes.price(code).await
    }
    async fn market_buy(&self, code: &str, qty: u64) -> anyhow::Result<String> {
        self.execute(code, Side::Buy, Order::Shares(qty.into()), config::fractional_deadline())
            .await
    }
    async fn market_sell(&self, code: &str, qty: u64) -> anyhow::Result<String> {
        self.execute(code, Side::Sell, Order::Shares(qty.into()), config::fractional_deadline())
            .await
    }
    async fn amount_buy(&self, code: &str, cents: u64, close: NaiveTime) -> anyhow::Result<String> {
        self.execute(code, Side::Buy, Order::Dollars(cents), close).await
    }
    async fn fractional_sell(&self, code: &str, qty: Quantity) -> anyhow::Result<String> {
        self.execute(code, Side::Sell, Order::FractionalSell(qty), config::fractional_deadline())
            .await
    }
    async fn cancel_order(&self, _id: &str) -> anyhow::Result<()> {
        Ok(())
    }
    async fn usd_buying_power(&self) -> anyhow::Result<f64> {
        Ok(self.book.lock().await.cash_usd)
    }
    async fn terminal_fill(&self, id: &str) -> Option<Quantity> {
        self.book.lock().await.fills.iter().find(|(k, _, _)| k == id).map(|(_, _, f)| f.qty)
    }
    async fn today_fills(&self) -> anyhow::Result<Vec<Fill>> {
        let today = self.market.now().date_naive();
        Ok(self
            .book
            .lock()
            .await
            .fills
            .iter()
            .filter(|(_, d, _)| *d == today)
            .map(|(_, _, f)| f.clone())
            .collect())
    }
    async fn balance(&self) -> anyhow::Result<Balance> {
        let book = self.book.lock().await.clone();
        let mut total = book.cash_usd;
        let mut positions = vec![];
        for (code, lot) in book.lots {
            let price = self.quotes.price(&code).await?;
            let value = price * lot.qty.shares();
            total += value;
            positions.push(Position {
                name: code.clone(),
                code,
                qty: lot.qty,
                avg_price: lot.cost / lot.qty.shares(),
                current_price: price,
                eval_krw: value,
            });
        }
        Ok(Balance {
            positions,
            cash_krw: book.cash_usd,
            total_eval_krw: total,
            fx_krw: None,
            engine_only: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn us_paper_charges_both_sides_and_rejects_oversell() {
        let mut book = Book {
            cash_usd: 1000.,
            ..Default::default()
        };
        let qty = "0.5".parse().unwrap();
        book.trade("BITX", Side::Buy, qty, 20., 0.001, true).unwrap();
        assert!(book.trade("BITX", Side::Sell, 1.into(), 20., 0.001, true).is_err());
        book.trade("BITX", Side::Sell, qty, 20., 0.001, true).unwrap();
        assert!((book.cash_usd - 999.98).abs() < 1e-8);
    }

    #[test]
    fn paper_cash_shortage_uses_live_cooldown_code() {
        let mut book = Book { cash_usd: 100., ..Default::default() };
        let err = book.trade("TQQQ", Side::Buy, 2.into(), 60., 0.001, false).unwrap_err();
        assert!(crate::runtime::external_reject(&err.to_string()).is_some(), "{err}");
    }

    #[test]
    fn dollar_buy_leaves_room_for_fee() {
        let mut book = Book { cash_usd: 100., ..Default::default() };
        let qty = dollar_qty(10_000, book.cash_usd, 0.01, 10.).unwrap();
        book.trade("BITX", Side::Buy, qty, 10., 0.01, true).unwrap();
        assert!(book.cash_usd >= 0.0 && book.cash_usd < 0.1, "{}", book.cash_usd);
    }
}
