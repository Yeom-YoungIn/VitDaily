use crate::quantity::Quantity;
use std::future::Future;

use chrono::{NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};

use crate::strategy::Bar;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Side {
    Buy,
    Sell,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub side: Side,
    pub code: String,
    pub qty: Quantity,
    pub price: f64,
    pub time: NaiveTime,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub code: String,
    pub name: String,
    pub qty: Quantity,
    pub avg_price: f64,
    pub current_price: f64,
    pub eval_krw: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Balance {
    pub positions: Vec<Position>,
    /// 금액 필드는 시장 통화 단위(국장 원, 미장 달러)다.
    pub cash_krw: f64,
    pub total_eval_krw: f64,
    /// 미장 달러의 당일 원화 환율(KIS 잔고 응답). 화면 환산용이며 계산에 쓰지 않는다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_krw: Option<f64>,
    /// 보유 종목은 자동매매 장부 수량만이고 예수금·총평가는 계좌 전체다(토스). 화면 문구용.
    #[serde(default)]
    pub engine_only: bool,
}

/// 증권사가 요청을 확실히 거부했다(응답 `rt_cd != "0"`). 그 밖의 오류(전송 실패·타임아웃·5xx·해석 불가)는 결과를 모르는 것으로 본다.
#[derive(Debug)]
pub struct Rejected(pub String);

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Rejected {}

/// 종목 분봉과 같은 응답에 실린 종목명(없으면 빈 값)
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MinuteBars {
    pub name: String,
    pub bars: Vec<Bar>,
}

// `async fn` 대신 `+ Send` future를 명시해야 런타임이 tokio::spawn 할 수 있다. 제네릭으로만 쓴다(dyn 금지).
pub trait Broker: Send + Sync {
    fn is_trading_day(&self, date: NaiveDate) -> impl Future<Output = anyhow::Result<bool>> + Send;
    /// 그날 정규장 종료 시각(현지). 모르는 증권사는 None이다.
    fn regular_end(&self, _date: NaiveDate) -> impl Future<Output = anyhow::Result<Option<NaiveTime>>> + Send {
        async { Ok(None) }
    }
    /// 당일 분봉(오름차순). 최근 일부만 줄 수 있으므로 호출자가 누적한다.
    fn minute_bars(&self, code: &str) -> impl Future<Output = anyhow::Result<MinuteBars>> + Send;
    /// KOSPI200 지수 당일 분봉(오름차순). 최근 일부만 줄 수 있다.
    fn index_minute_bars(&self) -> impl Future<Output = anyhow::Result<Vec<Bar>>> + Send;
    /// `end` 시각까지의 당일 분봉 한 쪽(오름차순, 최근 일부). 과거 구간을 거슬러 채울 때 쓴다. 기본은 지원하지 않아 빈 값이다.
    fn minute_bars_at(&self, _code: &str, _end: NaiveTime) -> impl Future<Output = anyhow::Result<MinuteBars>> + Send {
        async { Ok(MinuteBars::default()) }
    }
    /// 전략 비교용으로 저장할 KOSPI200 1분봉. None이면 `index_minute_bars`가 곧 1분봉이라 그것을 저장한다.
    fn comparison_index_bars(&self) -> impl Future<Output = Option<anyhow::Result<Vec<Bar>>>> + Send {
        async { None }
    }
    /// 미수 없이 살 수 있는 수량. `price`는 지정가(시장가면 None).
    fn kr_cash_qty(&self, _code: &str, _price: Option<u64>, _fee_rate: f64) -> impl Future<Output = anyhow::Result<Option<u64>>> + Send {
        async { Ok(None) }
    }
    /// 즉시 체결을 노리는 주문(국장 시장가, 미장은 시장가가 없어 현재가에 여유를 둔 지정가). 주문번호를 돌려준다
    fn market_buy(&self, code: &str, qty: u64) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn market_sell(&self, code: &str, qty: u64) -> impl Future<Output = anyhow::Result<String>> + Send;
    fn usd_buying_power(&self) -> impl Future<Output = anyhow::Result<f64>> + Send {
        async { anyhow::bail!("달러 매수가능금액 조회 미지원") }
    }
    fn amount_buy(&self, _code: &str, _cents: u64, _close: NaiveTime) -> impl Future<Output = anyhow::Result<String>> + Send {
        async { Err(Rejected("금액 주문 미지원".into()).into()) }
    }
    fn fractional_sell(&self, _code: &str, _qty: Quantity) -> impl Future<Output = anyhow::Result<String>> + Send {
        async { Err(Rejected("소수점 매도 미지원".into()).into()) }
    }
    fn terminal_fill(&self, _id: &str) -> impl Future<Output = Option<Quantity>> + Send {
        async { None }
    }
    /// 국장 지정가 매수(원). 주문번호를 돌려준다
    fn limit_buy(&self, _code: &str, _qty: u64, _price: u64) -> impl Future<Output = anyhow::Result<String>> + Send {
        async { anyhow::bail!("이 증권사는 지정가 매수를 지원하지 않습니다") }
    }
    /// 미체결 잔량 취소
    fn cancel_order(&self, order_id: &str) -> impl Future<Output = anyhow::Result<()>> + Send;
    fn balance(&self) -> impl Future<Output = anyhow::Result<Balance>> + Send;
    fn positions(&self) -> impl Future<Output = anyhow::Result<Vec<Position>>> + Send {
        async { Ok(self.balance().await?.positions) }
    }
    /// 증권사가 보고한 계좌 총평가금액.
    fn account_value_krw(&self) -> impl Future<Output = anyhow::Result<f64>> + Send {
        async { Ok(self.balance().await?.total_eval_krw) }
    }
    fn api_latency_ms(&self) -> Option<u64> {
        None
    }
    /// 현재가. 기본은 받은 분봉의 마지막 종가다.
    fn last_price(&self, code: &str) -> impl Future<Output = anyhow::Result<f64>> + Send {
        async move { self.minute_bars(code).await?.bars.last().map(|b| b.close).ok_or_else(|| anyhow::anyhow!("{code} 현재가 없음")) }
    }
    fn today_fills(&self) -> impl Future<Output = anyhow::Result<Vec<Fill>>> + Send;
    /// `end` 이하 최근 `days`개 일봉(수정주가, 날짜 오름차순)
    fn daily_bars(&self, _code: &str, _end: NaiveDate, _days: usize) -> impl Future<Output = anyhow::Result<Vec<crate::overnight::DailyBar>>> + Send {
        async { anyhow::bail!("일봉 조회 미지원") }
    }
    /// 계좌에 자동매매와 무관한 보유분이 섞여 계좌 평가액으로 월 손실을 판단할 수 없다(토스).
    fn mixed_account(&self) -> bool {
        false
    }
}

/// 국장·미장 엔진이 같은 모드의 KIS 클라이언트(토큰·호출 간격)를 같이 쓰도록 `Arc`로 넘긴다.
impl<B: Broker> Broker for std::sync::Arc<B> {
    fn is_trading_day(&self, date: NaiveDate) -> impl Future<Output = anyhow::Result<bool>> + Send {
        (**self).is_trading_day(date)
    }
    fn minute_bars(&self, code: &str) -> impl Future<Output = anyhow::Result<MinuteBars>> + Send {
        (**self).minute_bars(code)
    }
    fn index_minute_bars(&self) -> impl Future<Output = anyhow::Result<Vec<Bar>>> + Send {
        (**self).index_minute_bars()
    }
    fn regular_end(&self, date: NaiveDate) -> impl Future<Output = anyhow::Result<Option<NaiveTime>>> + Send {
        (**self).regular_end(date)
    }
    fn comparison_index_bars(&self) -> impl Future<Output = Option<anyhow::Result<Vec<Bar>>>> + Send {
        (**self).comparison_index_bars()
    }
    fn minute_bars_at(&self, code: &str, end: NaiveTime) -> impl Future<Output = anyhow::Result<MinuteBars>> + Send {
        (**self).minute_bars_at(code, end)
    }
    fn kr_cash_qty(&self, code: &str, price: Option<u64>, fee_rate: f64) -> impl Future<Output = anyhow::Result<Option<u64>>> + Send {
        (**self).kr_cash_qty(code, price, fee_rate)
    }
    fn market_buy(&self, code: &str, qty: u64) -> impl Future<Output = anyhow::Result<String>> + Send {
        (**self).market_buy(code, qty)
    }
    fn market_sell(&self, code: &str, qty: u64) -> impl Future<Output = anyhow::Result<String>> + Send {
        (**self).market_sell(code, qty)
    }
    fn usd_buying_power(&self) -> impl Future<Output = anyhow::Result<f64>> + Send {
        (**self).usd_buying_power()
    }
    fn amount_buy(&self, code: &str, cents: u64, close: NaiveTime) -> impl Future<Output = anyhow::Result<String>> + Send {
        (**self).amount_buy(code, cents, close)
    }
    fn fractional_sell(&self, code: &str, qty: Quantity) -> impl Future<Output = anyhow::Result<String>> + Send {
        (**self).fractional_sell(code, qty)
    }
    fn terminal_fill(&self, id: &str) -> impl Future<Output = Option<Quantity>> + Send {
        (**self).terminal_fill(id)
    }
    fn limit_buy(&self, code: &str, qty: u64, price: u64) -> impl Future<Output = anyhow::Result<String>> + Send {
        (**self).limit_buy(code, qty, price)
    }
    fn cancel_order(&self, order_id: &str) -> impl Future<Output = anyhow::Result<()>> + Send {
        (**self).cancel_order(order_id)
    }
    fn balance(&self) -> impl Future<Output = anyhow::Result<Balance>> + Send {
        (**self).balance()
    }
    fn api_latency_ms(&self) -> Option<u64> {
        (**self).api_latency_ms()
    }
    fn last_price(&self, code: &str) -> impl Future<Output = anyhow::Result<f64>> + Send {
        (**self).last_price(code)
    }
    fn today_fills(&self) -> impl Future<Output = anyhow::Result<Vec<Fill>>> + Send {
        (**self).today_fills()
    }
    fn daily_bars(&self, code: &str, end: NaiveDate, days: usize) -> impl Future<Output = anyhow::Result<Vec<crate::overnight::DailyBar>>> + Send {
        (**self).daily_bars(code, end, days)
    }
    fn mixed_account(&self) -> bool {
        (**self).mixed_account()
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;

    /// 주문은 즉시 마지막 분봉 close로 체결한다.
    /// shortcut: 종목 구분 없이 분봉 하나만 쓴다, 여러 종목을 재생하는 테스트가 생기면 code별로 나눈다.
    pub(crate) struct FakeBroker {
        pub trading_day: bool,
        pub bars: Mutex<Vec<Bar>>,
        pub index_bars: Mutex<Vec<Bar>>,
        pub cash: Mutex<f64>,
        pub buy_cap: Mutex<Option<u64>>,
        pub cap_error: bool,
        pub positions: Mutex<Vec<Position>>,
        pub fills: Mutex<Vec<Fill>>,
        pub fail_next_sells: AtomicU32,
        /// 이 시각 이후 지정가 매수는 접수만 하고 체결하지 않는다(마감 동시호가 대기)
        pub hold_limits_from: Mutex<Option<NaiveTime>>,
        /// 설정하면 이 시각까지의 분봉만 보인다(런타임 재생용).
        pub now: Mutex<Option<NaiveTime>>,
        /// 이 횟수만큼 잔고 조회를 실패시킨다.
        pub fail_next_positions: AtomicU32,
        /// 이 횟수만큼 매수를 체결 없이 전송 오류(결과 불명)로 돌려준다.
        pub unknown_next_buys: AtomicU32,
        /// 설정하면 모든 매수를 이 메시지로 거절한다.
        pub reject_buys_with: Mutex<Option<String>>,
        /// 이 횟수만큼 체결 조회를 전송 오류로 돌려준다.
        pub fail_next_fills: AtomicU32,
        /// 이 종목들은 분봉을 돌려주지 않는다(새 종목 분봉이 끝내 오지 않는 경우 재생용).
        pub silent_codes: Mutex<Vec<String>>,
        /// 분봉 응답에 실어 줄 종목명
        pub name: String,
        /// Some이면 매매용 지수와 따로 받는 비교용 지수 1분봉(모의 재생용)
        pub comparison_index: Mutex<Option<Vec<Bar>>>,
        /// 시세 조회·주문 호출 순서("bars:<종목>", "page:<종목>", "buy:<종목>")
        pub calls: Mutex<Vec<String>>,
        /// Some(n)이면 종목 분봉 응답이 최근 n개만 준다(KIS 한 쪽 30건 재현).
        pub window: Option<usize>,
        /// 금액 주문 단위 수(달러 센트 100, 원 1)
        pub amount_units: f64,
        /// 정규장 종료 시각 조회 결과(Err는 조회 실패)
        pub regular_end: Result<Option<NaiveTime>, String>,
        /// 일봉(날짜 오름차순). 비어 있으면 조회 실패
        pub daily: Mutex<Vec<crate::overnight::DailyBar>>,
    }

    impl FakeBroker {
        pub fn new(bars: Vec<Bar>, index_bars: Vec<Bar>, cash: f64) -> Self {
            Self {
                trading_day: true,
                bars: Mutex::new(bars),
                index_bars: Mutex::new(index_bars),
                cash: Mutex::new(cash),
                buy_cap: Mutex::new(None),
                cap_error: false,
                positions: Mutex::new(Vec::new()),
                fills: Mutex::new(Vec::new()),
                fail_next_sells: AtomicU32::new(0),
                hold_limits_from: Mutex::new(None),
                now: Mutex::new(None),
                fail_next_positions: AtomicU32::new(0),
                unknown_next_buys: AtomicU32::new(0),
                reject_buys_with: Mutex::new(None),
                fail_next_fills: AtomicU32::new(0),
                silent_codes: Mutex::new(Vec::new()),
                name: String::new(),
                comparison_index: Mutex::new(None),
                calls: Mutex::new(Vec::new()),
                window: None,
                amount_units: 100.0,
                regular_end: Ok(None),
                daily: Mutex::new(vec![]),
            }
        }

        fn page(&self, code: &str, end: NaiveTime) -> MinuteBars {
            if self.silent_codes.lock().unwrap().iter().any(|c| c == code) {
                return MinuteBars::default();
            }
            let mut bars: Vec<Bar> = self.visible(&self.bars.lock().unwrap()).into_iter().filter(|b| b.time <= end).collect();
            if let Some(n) = self.window {
                bars = bars.split_off(bars.len().saturating_sub(n));
            }
            MinuteBars { name: self.name.clone(), bars }
        }

        fn visible(&self, bars: &[Bar]) -> Vec<Bar> {
            let now = *self.now.lock().unwrap();
            bars.iter().filter(|b| now.is_none_or(|n| b.time <= n)).cloned().collect()
        }

        fn last(&self) -> anyhow::Result<(f64, NaiveTime)> {
            let bars = self.visible(&self.bars.lock().unwrap());
            let b = bars.last().ok_or_else(|| anyhow::anyhow!("no bars"))?;
            Ok((b.close, b.time))
        }

        fn fill(&self, side: Side, code: &str, qty: Quantity) -> anyhow::Result<String> {
            let (price, time) = self.last()?;
            let mut positions = self.positions.lock().unwrap();
            let idx = positions.iter().position(|p| p.code == code);
            match (side, idx) {
                (Side::Buy, Some(i)) => {
                    let p = &mut positions[i];
                    p.avg_price = (p.avg_price * p.qty.shares() + price * qty.shares()) / (p.qty + qty).shares();
                    p.qty += qty;
                }
                (Side::Buy, None) => positions.push(Position {
                    code: code.into(), name: code.into(), qty, avg_price: price, current_price: price, eval_krw: price * qty.shares(),
                }),
                (Side::Sell, Some(i)) if positions[i].qty >= qty => {
                    positions[i].qty -= qty;
                    if positions[i].qty == 0 {
                        positions.remove(i);
                    }
                }
                (Side::Sell, _) => return Err(Rejected(format!("sell {qty} exceeds holding of {code}")).into()),
            }
            let signed = if side == Side::Buy { -1.0 } else { 1.0 };
            *self.cash.lock().unwrap() += signed * price * qty.shares();
            let mut fills = self.fills.lock().unwrap();
            fills.push(Fill { side, code: code.into(), qty, price, time });
            Ok(fills.len().to_string())
        }
    }

    impl Broker for FakeBroker {
        async fn kr_cash_qty(&self, _: &str, _: Option<u64>, _: f64) -> anyhow::Result<Option<u64>> {
            anyhow::ensure!(!self.cap_error, "injected lookup failure");
            Ok(*self.buy_cap.lock().unwrap())
        }
        async fn is_trading_day(&self, _date: NaiveDate) -> anyhow::Result<bool> {
            Ok(self.trading_day)
        }
        async fn daily_bars(&self, _code: &str, end: NaiveDate, days: usize) -> anyhow::Result<Vec<crate::overnight::DailyBar>> {
            let rows: Vec<_> = self.daily.lock().unwrap().iter().filter(|r| r.date <= end).cloned().collect();
            anyhow::ensure!(!rows.is_empty(), "injected daily error");
            Ok(rows[rows.len().saturating_sub(days)..].to_vec())
        }
        async fn regular_end(&self, _date: NaiveDate) -> anyhow::Result<Option<NaiveTime>> {
            self.regular_end.clone().map_err(anyhow::Error::msg)
        }
        async fn minute_bars(&self, code: &str) -> anyhow::Result<MinuteBars> {
            self.calls.lock().unwrap().push(format!("bars:{code}"));
            Ok(self.page(code, NaiveTime::from_hms_opt(23, 59, 59).unwrap()))
        }
        async fn minute_bars_at(&self, code: &str, end: NaiveTime) -> anyhow::Result<MinuteBars> {
            self.calls.lock().unwrap().push(format!("page:{code}"));
            Ok(self.page(code, end))
        }
        async fn index_minute_bars(&self) -> anyhow::Result<Vec<Bar>> {
            Ok(self.visible(&self.index_bars.lock().unwrap()))
        }
        async fn comparison_index_bars(&self) -> Option<anyhow::Result<Vec<Bar>>> {
            let bars = self.comparison_index.lock().unwrap().clone()?;
            Some(Ok(self.visible(&bars)))
        }
        async fn market_buy(&self, code: &str, qty: u64) -> anyhow::Result<String> {
            self.calls.lock().unwrap().push(format!("buy:{code}"));
            if self.unknown_next_buys.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                anyhow::bail!("injected timeout");
            }
            if let Some(msg) = self.reject_buys_with.lock().unwrap().clone() {
                return Err(Rejected(msg).into());
            }
            self.fill(Side::Buy, code, qty.into())
        }
        async fn usd_buying_power(&self) -> anyhow::Result<f64> {
            Ok(*self.cash.lock().unwrap())
        }
        async fn amount_buy(&self, code: &str, cents: u64, _close: NaiveTime) -> anyhow::Result<String> {
            let (price, _) = self.last()?;
            self.calls.lock().unwrap().push(format!("amount:{code}"));
            let shares = cents as f64 / self.amount_units / price;
            self.fill(Side::Buy, code, format!("{shares:.6}").parse().map_err(anyhow::Error::msg)?)
        }
        async fn fractional_sell(&self, code: &str, qty: Quantity) -> anyhow::Result<String> {
            self.calls.lock().unwrap().push(format!("fractional_sell:{code}"));
            if self.fail_next_sells.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                return Err(Rejected("injected sell failure".into()).into());
            }
            self.fill(Side::Sell, code, qty)
        }
        async fn terminal_fill(&self, id: &str) -> Option<Quantity> {
            let index = id.parse::<usize>().ok()?.checked_sub(1)?;
            self.fills.lock().unwrap().get(index).map(|f| f.qty)
        }
        async fn limit_buy(&self, code: &str, qty: u64, price: u64) -> anyhow::Result<String> {
            self.calls.lock().unwrap().push(format!("limit:{code}@{price}"));
            if let Some(msg) = self.reject_buys_with.lock().unwrap().clone() {
                return Err(Rejected(msg).into());
            }
            if self.hold_limits_from.lock().unwrap().is_some_and(|h| self.now.lock().unwrap().is_some_and(|n| n >= h)) {
                return Ok("held".into());
            }
            self.fill(Side::Buy, code, qty.into())
        }
        async fn market_sell(&self, code: &str, qty: u64) -> anyhow::Result<String> {
            self.calls.lock().unwrap().push(format!("sell:{code}"));
            if self.fail_next_sells.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                return Err(Rejected("injected sell failure".into()).into());
            }
            self.fill(Side::Sell, code, qty.into())
        }
        async fn cancel_order(&self, order_id: &str) -> anyhow::Result<()> {
            let now = self.now.lock().unwrap().map(|n| n.format("%H:%M").to_string()).unwrap_or_default();
            self.calls.lock().unwrap().push(format!("cancel:{order_id}@{now}"));
            Ok(())
        }
        async fn balance(&self) -> anyhow::Result<Balance> {
            if self.fail_next_positions.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                anyhow::bail!("injected positions error");
            }
            let held = self.positions.lock().unwrap();
            let cash_krw = *self.cash.lock().unwrap();
            let mut positions = held.clone();
            if !positions.is_empty() {
                let (close, _) = self.last()?;
                for position in &mut positions {
                    position.current_price = close;
                    position.eval_krw = position.qty.shares() * close;
                }
            }
            let total_eval_krw = cash_krw + positions.iter().map(|p| p.eval_krw).sum::<f64>();
            Ok(Balance { positions, cash_krw, total_eval_krw, fx_krw: None, engine_only: false })
        }
        async fn today_fills(&self) -> anyhow::Result<Vec<Fill>> {
            if self.fail_next_fills.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                anyhow::bail!("injected timeout");
            }
            Ok(self.fills.lock().unwrap().clone())
        }
    }

    mod tests {
        use super::*;
        use std::pin::pin;
        use std::task::{Context, Poll, Waker};

        // FakeBroker의 future는 await 지점이 없어 한 번 poll로 끝난다.
        fn ready<F: Future>(f: F) -> F::Output {
            match pin!(f).poll(&mut Context::from_waker(Waker::noop())) {
                Poll::Ready(v) => v,
                Poll::Pending => panic!("FakeBroker future pending"),
            }
        }

        fn bar(h: u32, m: u32, close: f64) -> Bar {
            let time = NaiveTime::from_hms_opt(h, m, 0).unwrap();
            Bar { time, open: close, high: close, low: close, close, volume: 1 }
        }

        #[test]
        fn fills_at_last_close_and_injects_sell_failure() {
            let b = FakeBroker::new(vec![bar(9, 5, 10_000.0)], vec![], 1_000_000.0);
            ready(b.market_buy("122630", 10)).unwrap();
            b.bars.lock().unwrap().push(bar(9, 6, 10_100.0));
            assert_eq!(ready(b.account_value_krw()).unwrap(), 1_001_000.0);

            b.fail_next_sells.store(1, Ordering::SeqCst);
            assert!(ready(b.market_sell("122630", 10)).is_err());
            ready(b.market_sell("122630", 10)).unwrap();

            let fills = ready(b.today_fills()).unwrap();
            assert_eq!(fills.len(), 2);
            assert_eq!(fills[1], Fill { side: Side::Sell, code: "122630".into(), qty: 10.into(), price: 10_100.0, time: bar(9, 6, 0.0).time });
            assert!(ready(b.positions()).unwrap().is_empty());
            assert!(ready(b.market_sell("122630", 1)).is_err(), "보유보다 많이 팔 수 없다");
        }
    }
}

#[cfg(test)]
#[test]
fn fractional_position_quantity_round_trips_exactly() {
    let mut row = serde_json::to_value(Position::default()).unwrap();
    row["qty"] = serde_json::json!("0.000001000");
    let position = serde_json::from_value::<Position>(row.clone()).expect("one microshare");
    assert_eq!(position.qty.to_string(), "0.000001");
    assert_eq!(serde_json::to_value(position).unwrap()["qty"], "0.000001");
    row["qty"] = serde_json::json!("0.000000001");
    assert!(serde_json::from_value::<Position>(row).is_err(), "소수점 8자리(업비트 BTC 단위)까지만 받는다");
}
