//! 비트코인 모의 엔진의 가상 체결 브로커. 시세는 `quotes`(키 없는 업비트 클라이언트)에서 읽고,
//! 주문은 현재가로 즉시 체결한 것으로 엔진 폴더의 `paper_ledger.json`에 적는다. 주문 API는 부르지 않는다.
use std::path::PathBuf;

use chrono::{NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use chrono::Timelike;

use crate::broker::{Balance, Broker, Fill, MinuteBars, Position, Rejected, Side};
use crate::config::{BtcPaper, Market};
use crate::quantity::Quantity;
use crate::strategy::Bar;
use crate::upbit::BTC_MARKET;

const LEDGER_FILE: &str = "paper_ledger.json";
/// 업비트 KRW 마켓 최소 주문 금액(실전은 주문 가능 정보 API로 받는다)
const MIN_ORDER_KRW: f64 = 5_000.0;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Book {
    cash_krw: f64,
    qty: Quantity,
    /// 보유 수량의 매입 원가 합(평단 계산용)
    cost_krw: f64,
    /// 오늘 체결만 남긴다(지난 체결은 일지에 있다).
    fills: Vec<(String, NaiveDate, Fill)>,
}

pub struct PaperUpbit<Q> {
    quotes: Q,
    dir: PathBuf,
    fee_rate: f64,
    book: Mutex<Book>,
}

impl<Q: Broker> PaperUpbit<Q> {
    pub fn new(quotes: Q, dir: PathBuf, paper: &BtcPaper) -> anyhow::Result<Self> {
        let book = crate::storage::read_json::<Book>(&dir.join(LEDGER_FILE))
            .map_err(|e| e.context("가상 장부(paper_ledger.json)를 읽지 못함"))?
            .unwrap_or(Book { cash_krw: paper.cash_krw, ..Book::default() });
        Ok(Self { quotes, dir, fee_rate: paper.fee_rate, book: Mutex::new(book) })
    }

    /// 현재가로 즉시 체결해 장부에 적는다. 저장하지 못하면 체결도 없던 일로 돌린다.
    async fn execute(&self, code: &str, order: impl FnOnce(&mut Book, f64) -> anyhow::Result<Fill>) -> anyhow::Result<String> {
        if code != BTC_MARKET {
            return Err(Rejected(format!("업비트 엔진은 {BTC_MARKET}만 거래합니다: {code}")).into());
        }
        // 주문 전 조회 실패는 주문을 내지 않은 것이라 확실한 거부로 돌려준다.
        let price = self.quotes.last_price(code).await.map_err(|e| Rejected(format!("현재가 조회 실패: {e:#}")))?;
        let now = Market::Btc.now();
        let mut book = self.book.lock().await;
        let before = book.clone();
        let fill = order(&mut book, price)?;
        let id = format!("paper-{}", uuid::Uuid::new_v4());
        book.fills.retain(|(_, date, _)| *date == now.date_naive());
        book.fills.push((id.clone(), now.date_naive(), Fill { time: now.time().with_nanosecond(0).unwrap_or(now.time()), ..fill }));
        if let Err(e) = crate::storage::write_json_atomic(&self.dir.join(LEDGER_FILE), &*book) {
            *book = before;
            return Err(Rejected(format!("가상 장부를 저장하지 못해 주문하지 않음: {e:#}")).into());
        }
        Ok(id)
    }
}

impl<Q: Broker> Broker for PaperUpbit<Q> {
    async fn is_trading_day(&self, date: NaiveDate) -> anyhow::Result<bool> {
        self.quotes.is_trading_day(date).await
    }

    async fn minute_bars(&self, code: &str) -> anyhow::Result<MinuteBars> {
        self.quotes.minute_bars(code).await
    }

    async fn index_minute_bars(&self) -> anyhow::Result<Vec<Bar>> {
        self.quotes.index_minute_bars().await
    }

    async fn market_buy(&self, _code: &str, _qty: u64) -> anyhow::Result<String> {
        Err(Rejected("업비트는 금액 매수만 냅니다".into()).into())
    }

    async fn market_sell(&self, code: &str, qty: u64) -> anyhow::Result<String> {
        self.fractional_sell(code, qty.into()).await
    }

    /// 실전처럼 가상 원화에서 수수료를 뺀 만큼까지만 산다.
    async fn amount_buy(&self, code: &str, krw: u64, _close: NaiveTime) -> anyhow::Result<String> {
        let fee_rate = self.fee_rate;
        self.execute(code, |book, price| {
            let amount = (krw as f64).min((book.cash_krw / (1.0 + fee_rate)).floor());
            if amount < MIN_ORDER_KRW {
                return Err(Rejected(format!("매수 금액 {amount:.0}원이 최소 주문 금액 {MIN_ORDER_KRW:.0}원보다 작음(가상 원화 {:.0}원)", book.cash_krw)).into());
            }
            let units = (amount / price * 1e8).floor() as u64;
            let qty: Quantity = format!("{}.{:08}", units / 100_000_000, units % 100_000_000).parse().map_err(anyhow::Error::msg)?;
            let cost = qty.shares() * price;
            book.cash_krw -= cost * (1.0 + fee_rate);
            book.cost_krw += cost;
            book.qty += qty;
            Ok(Fill { side: Side::Buy, code: code.into(), qty, price, time: NaiveTime::MIN })
        })
        .await
    }

    async fn fractional_sell(&self, code: &str, qty: Quantity) -> anyhow::Result<String> {
        let fee_rate = self.fee_rate;
        self.execute(code, |book, price| {
            if qty > book.qty {
                return Err(Rejected(format!("{code} 매도 {qty}가 가상 보유 {}보다 많음", book.qty)).into());
            }
            book.cost_krw -= book.cost_krw * qty.shares() / book.qty.shares();
            book.qty -= qty;
            book.cash_krw += qty.shares() * price * (1.0 - fee_rate);
            Ok(Fill { side: Side::Sell, code: code.into(), qty, price, time: NaiveTime::MIN })
        })
        .await
    }

    /// 즉시 체결이라 장부에 있는 주문은 모두 종결이다.
    async fn terminal_fill(&self, id: &str) -> Option<Quantity> {
        self.book.lock().await.fills.iter().find(|(i, ..)| i == id).map(|(.., f)| f.qty)
    }

    async fn cancel_order(&self, _order_id: &str) -> anyhow::Result<()> {
        Ok(())
    }

    async fn balance(&self) -> anyhow::Result<Balance> {
        let last = self.quotes.last_price(BTC_MARKET).await?;
        let book = self.book.lock().await;
        let held = book.qty.shares();
        let positions = (held > 0.0)
            .then(|| Position { code: BTC_MARKET.into(), name: "비트코인".into(), qty: book.qty, avg_price: book.cost_krw / held, current_price: last, eval_krw: held * last })
            .into_iter()
            .collect();
        Ok(Balance { positions, cash_krw: book.cash_krw, total_eval_krw: book.cash_krw + held * last, fx_krw: None, engine_only: false })
    }

    fn api_latency_ms(&self) -> Option<u64> {
        self.quotes.api_latency_ms()
    }

    async fn last_price(&self, code: &str) -> anyhow::Result<f64> {
        self.quotes.last_price(code).await
    }

    async fn today_fills(&self) -> anyhow::Result<Vec<Fill>> {
        let today = Market::Btc.now().date_naive();
        Ok(self.book.lock().await.fills.iter().filter(|(_, date, _)| *date == today).map(|(.., f)| f.clone()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::fake::FakeBroker;

    fn quotes(price: f64) -> FakeBroker {
        let bar = Bar { time: NaiveTime::from_hms_opt(9, 0, 0).unwrap(), open: price, high: price, low: price, close: price, volume: 1 };
        FakeBroker::new(vec![bar.clone()], vec![bar], 0.0)
    }

    fn paper(dir: &std::path::Path, price: f64) -> PaperUpbit<FakeBroker> {
        PaperUpbit::new(quotes(price), dir.to_path_buf(), &BtcPaper { cash_krw: 1_000_000.0, fee_rate: 0.0005 }).unwrap()
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(f)
    }

    fn q(s: &str) -> Quantity {
        s.parse().unwrap()
    }

    #[test]
    fn buy_fills_at_quote_with_fee_and_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let p = paper(dir.path(), 1e8);
        let id = block_on(p.amount_buy(BTC_MARKET, 500_000, NaiveTime::MIN)).unwrap();
        assert_eq!(block_on(p.terminal_fill(&id)), Some(q("0.005")));
        let fills = block_on(p.today_fills()).unwrap();
        assert_eq!(fills.iter().map(|f| (f.side, f.qty, f.price)).collect::<Vec<_>>(), [(Side::Buy, q("0.005"), 1e8)]);

        let b = block_on(paper(dir.path(), 1e8).balance()).unwrap();
        assert!((b.cash_krw - (1_000_000.0 - 500_000.0 * 1.0005)).abs() < 1e-6, "{}", b.cash_krw);
        assert_eq!(b.positions.iter().map(|p| (p.code.as_str(), p.qty, p.avg_price)).collect::<Vec<_>>(), [(BTC_MARKET, q("0.005"), 1e8)]);
    }

    #[test]
    fn buy_below_upbit_minimum_after_cash_cap_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let p = PaperUpbit::new(quotes(1e8), dir.path().to_path_buf(), &BtcPaper { cash_krw: 4_000.0, fee_rate: 0.0005 }).unwrap();
        let e = block_on(p.amount_buy(BTC_MARKET, 100_000, NaiveTime::MIN)).unwrap_err();
        assert!(e.downcast_ref::<Rejected>().is_some(), "{e:#}");
        assert!(block_on(p.today_fills()).unwrap().is_empty());
    }

    #[test]
    fn sell_credits_proceeds_minus_fee() {
        let dir = tempfile::tempdir().unwrap();
        block_on(paper(dir.path(), 1e8).amount_buy(BTC_MARKET, 500_000, NaiveTime::MIN)).unwrap();
        let p = paper(dir.path(), 1.1e8);
        block_on(p.fractional_sell(BTC_MARKET, q("0.005"))).unwrap();
        let b = block_on(p.balance()).unwrap();
        assert!((b.cash_krw - (1_000_000.0 - 500_250.0 + 550_000.0 * 0.9995)).abs() < 1e-6, "{}", b.cash_krw);
        assert!(b.positions.is_empty());
        assert_eq!(block_on(p.today_fills()).unwrap().len(), 2);
    }

    #[test]
    fn sell_more_than_held_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let p = paper(dir.path(), 1e8);
        block_on(p.amount_buy(BTC_MARKET, 500_000, NaiveTime::MIN)).unwrap();
        let e = block_on(p.fractional_sell(BTC_MARKET, q("0.006"))).unwrap_err();
        assert!(e.downcast_ref::<Rejected>().is_some(), "{e:#}");
    }
}
