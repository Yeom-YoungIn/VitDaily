//! 업비트 Open API 브로커(KRW-BTC 현물). 엔드포인트·필드는 https://docs.upbit.com/kr/reference 기준이다.
//! 계좌에 자동매매와 무관한 BTC가 있어, 토스와 같이 엔진 주문의 체결 장부(`upbit_ledger.json`)만 자기 보유로 본다.
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::broker::{Balance, Broker, Fill, MinuteBars, Rejected, Side};
use crate::config::Market;
use crate::kis::KeyStore;
use crate::quantity::Quantity;
use crate::strategy::Bar;
use crate::toss::{Held, Ledger, OrderSnapshot, OwnedOrder};

/// 업비트 비트코인 원화 마켓 코드
pub const BTC_MARKET: &str = "KRW-BTC";
/// 키체인 서비스 `stock-daytrader` 안의 업비트 키 묶음 계정 이름
pub const UPBIT_ACCOUNT: &str = "upbit";
const BASE_URL: &str = "https://api.upbit.com";
const LEDGER_FILE: &str = "upbit_ledger.json";
const NO_LATENCY: u64 = u64::MAX;
/// vitdaily 앱이 업비트 키를 둔 키체인 서비스와 항목
const VITDAILY_SERVICE: &str = "vitdaily";
const VITDAILY_KEYS: (&str, &str) = ("upbit_access_key", "upbit_secret_key");

/// 업비트 Open API 키 묶음. 키체인 묶음 항목(`all`) 안에 키 `upbit`로 JSON을 저장한다.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct UpbitCredentials {
    pub access_key: String,
    pub secret_key: String,
}

/// 묶음이 없으면 `None`, 깨졌으면 오류(값은 오류에 넣지 않는다).
pub fn load_credentials(store: &dyn KeyStore) -> anyhow::Result<Option<UpbitCredentials>> {
    store.get(UPBIT_ACCOUNT)?.map(|v| serde_json::from_str(&v).map_err(|_| anyhow!("키체인 업비트 키 묶음 형식 오류"))).transpose()
}

pub fn save_credentials(store: &dyn KeyStore, c: &UpbitCredentials) -> anyhow::Result<()> {
    store.set(UPBIT_ACCOUNT, &serde_json::to_string(c)?)
}

/// 서비스 `vitdaily`의 macOS 키체인(읽기 전용)
pub struct VitdailyKeychain;

impl KeyStore for VitdailyKeychain {
    fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
        match keyring::Entry::new(VITDAILY_SERVICE, key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn set(&self, _: &str, _: &str) -> anyhow::Result<()> {
        bail!("vitdaily 키체인은 읽기만 한다")
    }
    fn delete(&self, _: &str) -> anyhow::Result<()> {
        bail!("vitdaily 키체인은 읽기만 한다")
    }
}

/// 업비트 키가 아직 없으면 vitdaily 앱 키를 한 번 옮긴다. 옮겼으면 true.
pub fn import_vitdaily_keys(store: &dyn KeyStore, vitdaily: &dyn KeyStore) -> anyhow::Result<bool> {
    if store.get(UPBIT_ACCOUNT)?.is_some() {
        return Ok(false);
    }
    let (Some(access_key), Some(secret_key)) = (vitdaily.get(VITDAILY_KEYS.0)?, vitdaily.get(VITDAILY_KEYS.1)?) else { return Ok(false) };
    save_credentials(store, &UpbitCredentials { access_key, secret_key })?;
    Ok(true)
}

fn num(v: &Value, k: &str) -> anyhow::Result<f64> {
    match &v[k] {
        Value::String(s) => s.trim().parse::<f64>().with_context(|| format!("{k}={s:?}")),
        Value::Number(n) => n.as_f64().ok_or_else(|| anyhow!("{k}={n}")),
        other => bail!("{k} 없음({other})"),
    }
}

fn quantity(v: &Value, k: &str) -> anyhow::Result<Quantity> {
    let s = v[k].as_str().ok_or_else(|| anyhow!("{k} 없음"))?;
    s.parse().map_err(|e| anyhow!("{k}={s:?}: {e}"))
}

/// 서명할 쿼리 문자열. 업비트는 본문 키도 `key=value&…`로 이어 해시하므로 본문과 같은 순서로 만든다.
pub(crate) fn query_string(params: &[(&str, String)]) -> String {
    params.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")
}

/// `params` 순서 그대로의 JSON 본문(serde_json 객체는 키를 정렬할 수 있어 직접 만든다)
pub(crate) fn json_body(params: &[(&str, String)]) -> String {
    let fields: Vec<String> = params.iter().map(|(k, v)| format!("{}:{}", Value::from(*k), Value::from(v.as_str()))).collect();
    format!("{{{}}}", fields.join(","))
}

/// 시장 현지 날짜 `date`의 개장 시각 이후 KRW-BTC 1분봉(시작 시각 오름차순). 거래량 칸에는 거래대금(원)을 넣는다.
pub(crate) fn parse_candles(v: &Value, date: NaiveDate, market: Market) -> anyhow::Result<Vec<Bar>> {
    let rows = v.as_array().ok_or_else(|| anyhow!("분봉 목록 없음"))?;
    let mut bars = std::collections::BTreeMap::new();
    for r in rows {
        let start = market.localize(utc(r["candle_date_time_utc"].as_str().ok_or_else(|| anyhow!("candle_date_time_utc 없음"))?)?);
        let time = start.time();
        if start.date_naive() != date || time < market.open() {
            continue;
        }
        let volume = num(r, "candle_acc_trade_price")?.max(0.0).round() as u64;
        bars.insert(time, Bar { time, open: num(r, "opening_price")?, high: num(r, "high_price")?, low: num(r, "low_price")?, close: num(r, "trade_price")?, volume });
    }
    Ok(bars.into_values().collect())
}

/// 개별 주문 조회 응답의 누적 체결. 체결 금액은 `trades[].funds` 합이다.
pub(crate) fn parse_order(v: &Value) -> anyhow::Result<OrderSnapshot> {
    let state = v["state"].as_str().ok_or_else(|| anyhow!("state 없음"))?;
    let trades = v["trades"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut amount = 0.0;
    let mut filled_at = None;
    for t in trades {
        amount += num(t, "funds")?;
        let at = t["created_at"].as_str().ok_or_else(|| anyhow!("created_at 없음"))?;
        filled_at = filled_at.max(Some(DateTime::parse_from_rfc3339(at).with_context(|| format!("created_at={at:?}"))?));
    }
    Ok(OrderSnapshot { filled: quantity(v, "executed_volume")?, amount, filled_at, done: matches!(state, "done" | "cancel") })
}

/// 계좌의 BTC 보유(주문 대기 포함)와 원화 잔고
pub(crate) fn parse_accounts(v: &Value, last: f64) -> anyhow::Result<(Vec<Held>, f64)> {
    let rows = v.as_array().ok_or_else(|| anyhow!("계좌 목록 없음"))?;
    let row = |c: &str| rows.iter().find(|r| r["currency"].as_str() == Some(c));
    let cash = row("KRW").map_or(Ok(0.0), |r| num(r, "balance"))?;
    let held = match row("BTC") {
        Some(r) => vec![Held { code: BTC_MARKET.into(), name: "비트코인".into(), qty: quantity(r, "balance")? + quantity(r, "locked")?, last }],
        None => vec![],
    };
    Ok((held, cash))
}

/// 응답 본문을 해석한다. 오류 봉투가 있는 4xx는 확실한 거부(`Rejected`), 그 밖의 실패는 결과 불명이다.
pub(crate) fn parse_body(status: u16, text: &str) -> anyhow::Result<Value> {
    if (200..300).contains(&status) {
        return serde_json::from_str(text).context("응답 해석 실패");
    }
    let err = serde_json::from_str::<Value>(text).ok().map(|v| v["error"].clone()).filter(Value::is_object);
    let Some(err) = err else { bail!("HTTP {status}") };
    let why = format!("{}: {}", err["name"].as_str().map_or_else(|| err["name"].to_string(), str::to_string), err["message"].as_str().unwrap_or(""));
    if (400..500).contains(&status) {
        return Err(Rejected(why).into());
    }
    bail!("HTTP {status} {why}")
}

#[derive(Serialize)]
struct Claims<'a> {
    access_key: &'a str,
    nonce: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    query_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    query_hash_alg: Option<&'static str>,
}

fn auth_token(c: &UpbitCredentials, query: Option<&str>) -> anyhow::Result<String> {
    use sha2::{Digest, Sha512};
    let query_hash = query.filter(|q| !q.is_empty()).map(|q| hex::encode(Sha512::digest(q.as_bytes())));
    let claims = Claims { access_key: &c.access_key, nonce: uuid::Uuid::new_v4().to_string(), query_hash_alg: query_hash.as_ref().map(|_| "SHA512"), query_hash };
    let header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS512);
    Ok(jsonwebtoken::encode(&header, &claims, &jsonwebtoken::EncodingKey::from_secret(c.secret_key.as_bytes()))?)
}

pub struct UpbitClient {
    http: reqwest::Client,
    /// 없으면 시세만 읽는다(비트코인 ETF 엔진의 장 유형 판단용).
    creds: Option<UpbitCredentials>,
    market: Market,
    /// 엔진 폴더. 장부를 여기에 둔다.
    dir: PathBuf,
    ledger: Mutex<Ledger>,
    last_latency_ms: AtomicU64,
}

impl UpbitClient {
    pub fn new(creds: Option<UpbitCredentials>, market: Market, dir: PathBuf) -> anyhow::Result<Self> {
        let ledger = match creds {
            Some(_) => crate::storage::read_json::<Ledger>(&dir.join(LEDGER_FILE)).context("자동매매 장부(upbit_ledger.json)를 읽지 못함")?.unwrap_or_default(),
            None => Ledger::default(),
        };
        Ok(Self {
            http: reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?,
            creds,
            market,
            dir,
            ledger: Mutex::new(ledger),
            last_latency_ms: AtomicU64::new(NO_LATENCY),
        })
    }

    /// 엔진 시작 전 확인. 키가 있으면 계좌 조회, 없으면 시세 조회가 되는지 본다.
    pub async fn check_connection(&self) -> anyhow::Result<()> {
        match self.creds {
            Some(_) => self.call(Method::GET, "/v1/accounts", &[], None).await.map(drop).context("업비트 인증·계좌 확인 실패"),
            None => self.btc_bars().await.map(drop).context("업비트 시세 확인 실패"),
        }
    }

    fn today(&self) -> NaiveDate {
        self.market.now().date_naive()
    }

    /// `query`는 GET·DELETE 쿼리, `body`는 POST 본문. 키가 있으면 서명한다.
    async fn call(&self, method: Method, path: &str, query: &[(&str, String)], body: Option<&[(&str, String)]>) -> anyhow::Result<Value> {
        let mut req = self.http.request(method, format!("{BASE_URL}{path}")).query(query);
        if let Some(c) = &self.creds {
            let signed = body.map_or_else(|| query_string(query), query_string);
            req = req.bearer_auth(auth_token(c, Some(&signed))?);
        }
        if let Some(b) = body {
            req = req.header("Content-Type", "application/json").body(json_body(b));
        }
        let start = Instant::now();
        let res = req.send().await.map_err(reqwest::Error::without_url).with_context(|| format!("업비트 {path}"))?;
        let status = res.status().as_u16();
        let text = res.text().await.map_err(reqwest::Error::without_url).with_context(|| format!("업비트 {path}"))?;
        let v = parse_body(status, &text).with_context(|| format!("업비트 {path}"))?;
        self.last_latency_ms.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
        Ok(v)
    }

    /// 오늘(시장 현지) 개장 이후 KRW-BTC 1분봉 최근 200개
    pub async fn btc_bars(&self) -> anyhow::Result<Vec<Bar>> {
        let q = [("market", BTC_MARKET.to_string()), ("count", "200".to_string())];
        parse_candles(&self.call(Method::GET, "/v1/candles/minutes/1", &q, None).await?, self.today(), self.market)
    }

    async fn ticker(&self) -> anyhow::Result<f64> {
        let v = self.call(Method::GET, "/v1/ticker", &[("markets", BTC_MARKET.to_string())], None).await?;
        let last = num(&v[0], "trade_price")?;
        anyhow::ensure!(last.is_finite() && last > 0.0, "KRW-BTC 현재가 없음: {last}");
        Ok(last)
    }

    fn save(&self, ledger: &Ledger) -> anyhow::Result<()> {
        crate::storage::write_json_atomic(&self.dir.join(LEDGER_FILE), ledger)
    }

    async fn order_detail(&self, id: &str) -> anyhow::Result<OrderSnapshot> {
        parse_order(&self.call(Method::GET, "/v1/order", &[("identifier", id.to_string())], None).await?)
    }

    /// 미종결 엔진 주문의 체결을 장부에 반영하고, 지난 날짜의 종결 주문은 지운다. 접수되지 않은 주문(order_not_found)은 체결 없이 닫는다.
    async fn sync(&self, ledger: &mut Ledger) -> anyhow::Result<()> {
        let before = ledger.clone();
        let mut result = Ok(());
        for i in 0..ledger.orders.len() {
            if ledger.orders[i].done {
                continue;
            }
            let id = ledger.orders[i].id.clone();
            match self.order_detail(&id).await {
                Ok(s) => ledger.apply(&id, &s, self.market),
                Err(e) if e.downcast_ref::<Rejected>().is_some_and(|r| r.0.starts_with("order_not_found")) => ledger.orders[i].done = true,
                Err(e) => {
                    result = Err(e.context("엔진 주문 체결 조회 실패"));
                    break;
                }
            }
        }
        let today = self.today();
        ledger.orders.retain(|o| !o.done || o.date >= today);
        if *ledger != before {
            self.save(ledger)?;
        }
        result
    }

    /// 보내기 전에 장부에 적고 업비트 `identifier`로 쓴다. 결과를 모르면 장부에 남겨 다음 동기화 때 그 식별자로 찾는다.
    async fn order(&self, side: Side, code: &str, qty: Quantity, krw: Option<u64>) -> anyhow::Result<String> {
        if code != BTC_MARKET {
            return Err(Rejected(format!("업비트 엔진은 {BTC_MARKET}만 거래합니다: {code}")).into());
        }
        let id = format!("sd-{}", uuid::Uuid::new_v4());
        let mut ledger = self.ledger.lock().await;
        if side == Side::Sell {
            let (held, reserved, sellable) = ledger.sellable(code);
            if qty > sellable {
                return Err(Rejected(format!("{code} 매도 {qty}가 장부 매도 가능 수량({sellable} = 보유 {held} − 대기 {reserved})보다 많음")).into());
            }
        }
        ledger.orders.push(OwnedOrder {
            id: id.clone(),
            qty,
            order_amount_cents: None,
            fractional: true,
            price: krw.map(|k| k.to_string()).unwrap_or_default(),
            placed_at: Some(self.market.now()),
            code: code.to_string(),
            side,
            date: self.today(),
            filled: Quantity::default(),
            amount: 0.0,
            filled_at: None,
            done: false,
        });
        if let Err(e) = self.save(&ledger) {
            ledger.orders.pop();
            return Err(Rejected(format!("장부를 저장하지 못해 주문하지 않음: {e:#}")).into());
        }
        // 서명 문자열과 본문이 같은 키 순서를 쓰도록 이름순으로 둔다.
        let params: Vec<(&str, String)> = match (side, krw) {
            (Side::Buy, Some(k)) => vec![("identifier", id.clone()), ("market", code.into()), ("ord_type", "price".into()), ("price", k.to_string()), ("side", "bid".into())],
            (Side::Sell, None) => vec![("identifier", id.clone()), ("market", code.into()), ("ord_type", "market".into()), ("side", "ask".into()), ("volume", qty.to_string())],
            _ => unreachable!("업비트 엔진은 금액 매수·수량 매도만 낸다"),
        };
        match self.call(Method::POST, "/v1/orders", &[], Some(&params)).await {
            Ok(_) => Ok(id),
            Err(e) => {
                if e.downcast_ref::<Rejected>().is_some() {
                    ledger.orders.retain(|o| o.id != id);
                    if let Err(s) = self.save(&ledger) {
                        log::warn!("거부된 업비트 주문을 장부에서 지우지 못함(다음 동기화 때 닫힌다): {s:#}");
                    }
                }
                Err(e)
            }
        }
    }
}

impl Broker for UpbitClient {
    async fn is_trading_day(&self, _date: NaiveDate) -> anyhow::Result<bool> {
        Ok(true)
    }

    async fn minute_bars(&self, code: &str) -> anyhow::Result<MinuteBars> {
        anyhow::ensure!(code == BTC_MARKET, "업비트 엔진은 {BTC_MARKET} 분봉만 받습니다: {code}");
        Ok(MinuteBars { name: "비트코인".into(), bars: self.btc_bars().await? })
    }

    async fn index_minute_bars(&self) -> anyhow::Result<Vec<Bar>> {
        self.btc_bars().await
    }

    async fn market_buy(&self, _code: &str, _qty: u64) -> anyhow::Result<String> {
        Err(Rejected("업비트는 금액 매수만 냅니다".into()).into())
    }

    async fn market_sell(&self, code: &str, qty: u64) -> anyhow::Result<String> {
        self.order(Side::Sell, code, qty.into(), None).await
    }

    /// `krw` 원어치를 시장가로 산다. 주문 가능 원화에서 수수료를 뺀 만큼까지만 낸다.
    async fn amount_buy(&self, code: &str, krw: u64, _close: NaiveTime) -> anyhow::Result<String> {
        // 주문 전 조회가 실패하면 주문을 보내지 않았으므로 확실한 거부로 돌려준다(결과 불명으로 진입을 끊지 않게).
        let chance = async {
            let v = self.call(Method::GET, "/v1/orders/chance", &[("market", code.to_string())], None).await?;
            anyhow::Ok((num(&v, "bid_fee")?, num(&v["bid_account"], "balance")?, num(&v["market"]["bid"], "min_total")?))
        };
        let (fee, cash, min_total) = chance.await.map_err(|e| Rejected(format!("주문 가능 금액 조회 실패: {e:#}")))?;
        let amount = (krw as f64).min((cash / (1.0 + fee)).floor());
        if amount < min_total {
            return Err(Rejected(format!("매수 금액 {amount:.0}원이 최소 주문 금액 {min_total:.0}원보다 작음(주문 가능 {cash:.0}원)")).into());
        }
        self.order(Side::Buy, code, Quantity::default(), Some(amount as u64)).await
    }

    async fn fractional_sell(&self, code: &str, qty: Quantity) -> anyhow::Result<String> {
        self.order(Side::Sell, code, qty, None).await
    }

    async fn terminal_fill(&self, id: &str) -> Option<Quantity> {
        match self.order_detail(id).await {
            Ok(s) if s.done => Some(s.filled),
            Ok(_) => None,
            Err(e) => {
                log::warn!("업비트 주문 {id} 조회 실패: {e:#}");
                None
            }
        }
    }

    async fn cancel_order(&self, order_id: &str) -> anyhow::Result<()> {
        self.call(Method::DELETE, "/v1/order", &[("identifier", order_id.to_string())], None).await.map(drop)
    }

    /// 보유 종목은 자동매매 장부 수량만, 예수금·총평가는 업비트 계좌의 원화와 BTC 기준이다.
    async fn balance(&self) -> anyhow::Result<Balance> {
        let mut ledger = self.ledger.lock().await;
        self.sync(&mut ledger).await?;
        let last = self.ticker().await?;
        let (held, cash) = parse_accounts(&self.call(Method::GET, "/v1/accounts", &[], None).await?, last)?;
        let (positions, notes) = ledger.owned_on(&held, self.today());
        if !notes.is_empty() {
            self.save(&ledger)?;
        }
        drop(ledger);
        for n in notes {
            log::warn!("{n}");
            crate::runtime::record_event(&self.dir, crate::events::Level::Warn, "Broker API", &n, None);
        }
        let btc: f64 = held.iter().map(|h| h.qty.shares() * h.last).sum();
        Ok(Balance { positions, cash_krw: cash, total_eval_krw: cash + btc, fx_krw: None, engine_only: true })
    }

    fn api_latency_ms(&self) -> Option<u64> {
        Some(self.last_latency_ms.load(Ordering::Relaxed)).filter(|v| *v != NO_LATENCY)
    }

    async fn last_price(&self, _code: &str) -> anyhow::Result<f64> {
        self.ticker().await
    }

    async fn today_fills(&self) -> anyhow::Result<Vec<Fill>> {
        let mut ledger = self.ledger.lock().await;
        self.sync(&mut ledger).await?;
        Ok(ledger.fills(self.today()))
    }

    fn mixed_account(&self) -> bool {
        true
    }
}

/// 업비트 시각 문자열(`2026-12-11T09:00:00`, 오프셋 없음)을 UTC로 읽는다.
fn utc(s: &str) -> anyhow::Result<DateTime<FixedOffset>> {
    Ok(NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").with_context(|| format!("시각 {s:?}"))?.and_utc().fixed_offset())
}

/// 실제 업비트 계정으로 확인하는 테스트. 평소 `cargo test`에서는 빠진다. 이 기기 키체인의 업비트 키와 업비트 허용 IP가 필요하다.
/// ① 주문 생성 테스트(돈 안 듦): `cargo test --lib upbit::live::order_check -- --ignored --nocapture`
/// ② 실제 소액 매수·매도(약 6,000원, 수수료 약 6원): `UPBIT_LIVE_ORDER=yes cargo test --lib upbit::live::round_trip -- --ignored --nocapture`
#[cfg(test)]
mod live {
    use super::*;

    fn client(dir: &std::path::Path) -> UpbitClient {
        // 앱을 새로 켜기 전이면 vitdaily 키를 앱 시작 때와 같이 옮겨 둔다.
        import_vitdaily_keys(&crate::kis::Keychain, &VitdailyKeychain).expect("vitdaily 키 옮기기");
        let creds = load_credentials(&crate::kis::Keychain).expect("키체인 읽기").expect("키체인에 업비트 키가 없습니다(설정 > API 키)");
        UpbitClient::new(Some(creds), Market::Btc, dir.to_path_buf()).unwrap()
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    #[test]
    #[ignore = "실제 업비트 키로 주문 생성 테스트 API를 부른다"]
    fn order_check() {
        let dir = tempfile::tempdir().unwrap();
        let c = client(dir.path());
        block_on(async {
            c.check_connection().await.expect("계좌 조회(자산조회 권한·허용 IP)");
            let chance = c.call(Method::GET, "/v1/orders/chance", &[("market", BTC_MARKET.to_string())], None).await.expect("주문 가능 정보(주문조회 권한)");
            let (fee, krw, btc, min_total) = (num(&chance, "bid_fee").unwrap(), num(&chance["bid_account"], "balance").unwrap(), num(&chance["ask_account"], "balance").unwrap(), num(&chance["market"]["bid"], "min_total").unwrap());
            println!("수수료 {fee}, 원화 {krw:.0}원, BTC {btc}, 최소 주문 {min_total:.0}원");
            let price = c.ticker().await.expect("현재가");
            let buy = [("market", BTC_MARKET.to_string()), ("ord_type", "price".to_string()), ("price", format!("{}", min_total.ceil() as u64)), ("side", "bid".to_string())];
            // 잔고 부족(insufficient_funds_bid)은 서명·권한 검증을 통과한 뒤에 나오는 거부다.
            match c.call(Method::POST, "/v1/orders/test", &[], Some(&buy)).await {
                Ok(v) => println!("매수 테스트 통과: state={} uuid={}", v["state"], v["uuid"]),
                Err(e) => println!("매수 테스트 거부: {e:#}"),
            }
            let volume = format!("{:.8}", (min_total * 1.02 / price * 1e8).ceil() / 1e8);
            let sell = [("market", BTC_MARKET.to_string()), ("ord_type", "market".to_string()), ("side", "ask".to_string()), ("volume", volume.clone())];
            match c.call(Method::POST, "/v1/orders/test", &[], Some(&sell)).await {
                Ok(v) => println!("매도 테스트 통과({volume} BTC): state={}", v["state"]),
                Err(e) => println!("매도 테스트 거부({volume} BTC, 계좌 BTC {btc}): {e:#}"),
            }
        });
    }

    async fn wait_done(c: &UpbitClient, id: &str) -> Quantity {
        for _ in 0..20 {
            if let Some(q) = c.terminal_fill(id).await {
                return q;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        panic!("주문 {id}이 10초 안에 끝나지 않았습니다. 업비트 앱에서 확인하세요");
    }

    #[test]
    #[ignore = "실제 업비트 계좌에 소액 매수·매도 주문을 낸다"]
    fn round_trip() {
        assert_eq!(std::env::var("UPBIT_LIVE_ORDER").as_deref(), Ok("yes"), "실제 주문을 내려면 UPBIT_LIVE_ORDER=yes 를 붙여 실행한다");
        let dir = tempfile::tempdir().unwrap();
        let c = client(dir.path());
        block_on(async {
            let buy = c.amount_buy(BTC_MARKET, 6_000, NaiveTime::MIN).await.expect("매수 주문");
            let bought = wait_done(&c, &buy).await;
            let fills = c.today_fills().await.expect("체결 조회");
            println!("매수 {buy}: 체결 {bought} BTC, 장부 체결 {fills:?}");
            assert_eq!(fills.iter().filter(|f| f.side == Side::Buy).map(|f| f.qty).fold(Quantity::default(), |a, b| a + b), bought, "장부 체결 = 주문 체결");
            let sell = c.fractional_sell(BTC_MARKET, bought).await.expect("매도 주문");
            let sold = wait_done(&c, &sell).await;
            let fills = c.today_fills().await.expect("체결 조회");
            println!("매도 {sell}: 체결 {sold} BTC, 장부 체결 {fills:?}");
            assert_eq!(sold, bought, "산 만큼 팔았다");
            let ledger: Ledger = crate::storage::read_json(&dir.path().join(LEDGER_FILE)).unwrap().unwrap();
            assert!(ledger.lots.is_empty(), "장부 보유가 0이다: {:?}", ledger.lots);
            let (buy_amt, sell_amt): (f64, f64) = (fills.iter().filter(|f| f.side == Side::Buy).map(|f| f.price * f.qty.shares()).sum(), fills.iter().filter(|f| f.side == Side::Sell).map(|f| f.price * f.qty.shares()).sum());
            println!("매수 {buy_amt:.0}원 → 매도 {sell_amt:.0}원 (수수료 제외 차이 {:.0}원)", sell_amt - buy_amt);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Mutex as StdMutex;

    fn d(m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, day).unwrap()
    }

    fn candle(utc: &str, open: f64, close: f64, value: f64) -> Value {
        json!({"market": "KRW-BTC", "candle_date_time_utc": utc, "candle_date_time_kst": "", "opening_price": open, "high_price": close.max(open), "low_price": close.min(open), "trade_price": close, "timestamp": 0, "candle_acc_trade_price": value, "candle_acc_trade_volume": 0.01, "unit": 1})
    }

    #[test]
    fn candles_keep_session_bars_of_local_date_with_trade_value_as_volume() {
        // 최신순 응답. 08:59 KST는 개장 전, 전날 봉은 날짜가 달라 뺀다.
        let v = json!([
            candle("2026-12-11T00:01:00", 101.0, 102.0, 5_000_000.4),
            candle("2026-12-11T00:00:00", 100.0, 101.0, 3_000_000.6),
            candle("2026-12-10T23:59:00", 99.0, 100.0, 1.0),
            candle("2026-12-10T00:30:00", 1.0, 1.0, 1.0),
        ]);
        let bars = parse_candles(&v, d(12, 11), Market::Btc).unwrap();
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap();
        assert_eq!(bars.iter().map(|b| b.time).collect::<Vec<_>>(), vec![t(9, 0), t(9, 1)], "KST 09:00 이후 오름차순");
        assert_eq!((bars[0].open, bars[0].close, bars[0].volume), (100.0, 101.0, 3_000_001));
        // 같은 봉을 미국 동부(비트코인 ETF 엔진)로 보면 전날 19:00이라 개장(09:30) 전이다.
        let et = json!([candle("2026-12-11T14:30:00", 1.0, 2.0, 10.0)]);
        assert_eq!(parse_candles(&et, d(12, 11), Market::BtcUs).unwrap()[0].time, t(9, 30));
    }

    #[test]
    fn order_sums_trade_funds_and_is_final_when_done_or_cancelled() {
        let v = json!({"identifier": "sd-1", "state": "done", "executed_volume": "0.00012345", "trades": [
            {"funds": "6000.5", "volume": "0.0001", "price": "60005000", "created_at": "2026-12-11T09:05:01+09:00"},
            {"funds": "1470", "volume": "0.00002345", "price": "62686567", "created_at": "2026-12-11T09:05:03+09:00"},
        ]});
        let s = parse_order(&v).unwrap();
        assert_eq!(s.filled, "0.00012345".parse::<Quantity>().unwrap());
        assert_eq!((s.amount, s.done), (7470.5, true));
        assert_eq!(s.filled_at.unwrap().to_rfc3339(), "2026-12-11T09:05:03+09:00", "마지막 체결 시각");
        let waiting = json!({"state": "wait", "executed_volume": "0", "trades": []});
        assert_eq!(parse_order(&waiting).unwrap(), OrderSnapshot { filled: Quantity::default(), amount: 0.0, filled_at: None, done: false });
        assert!(parse_order(&json!({"state": "cancel", "executed_volume": "0", "trades": []})).unwrap().done);
    }

    #[test]
    fn accounts_count_locked_btc_and_krw_cash() {
        let v = json!([
            {"currency": "KRW", "balance": "150000.5", "locked": "10000", "unit_currency": "KRW"},
            {"currency": "BTC", "balance": "0.01", "locked": "0.002", "unit_currency": "KRW"},
            {"currency": "ETH", "balance": "1", "locked": "0", "unit_currency": "KRW"},
        ]);
        let (held, cash) = parse_accounts(&v, 100_000_000.0).unwrap();
        assert_eq!(cash, 150000.5, "주문 가능 원화");
        assert_eq!(held, vec![Held { code: BTC_MARKET.into(), name: "비트코인".into(), qty: "0.012".parse().unwrap(), last: 100_000_000.0 }]);
        assert!(parse_accounts(&json!([{"currency": "KRW", "balance": "1", "locked": "0"}]), 1.0).unwrap().0.is_empty());
    }

    #[test]
    fn signed_query_matches_body_key_order() {
        let p = [("identifier", "sd-1".to_string()), ("market", "KRW-BTC".to_string()), ("price", "10000".to_string())];
        assert_eq!(query_string(&p), "identifier=sd-1&market=KRW-BTC&price=10000");
        assert_eq!(json_body(&p), r#"{"identifier":"sd-1","market":"KRW-BTC","price":"10000"}"#);
    }

    #[test]
    fn error_envelope_4xx_is_rejected() {
        let e = parse_body(400, r#"{"error":{"name":"under_min_total_bid","message":"최소주문금액 이상"}}"#).unwrap_err();
        assert!(e.downcast_ref::<Rejected>().is_some_and(|r| r.0.starts_with("under_min_total_bid")));
        assert!(parse_body(500, "").unwrap_err().downcast_ref::<Rejected>().is_none(), "5xx는 결과 불명");
    }

    #[derive(Default)]
    struct MemStore(StdMutex<HashMap<String, String>>);
    impl KeyStore for MemStore {
        fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn set(&self, key: &str, value: &str) -> anyhow::Result<()> {
            self.0.lock().unwrap().insert(key.into(), value.into());
            Ok(())
        }
        fn delete(&self, key: &str) -> anyhow::Result<()> {
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[test]
    fn vitdaily_keys_are_imported_once() {
        let (ours, vit) = (MemStore::default(), MemStore::default());
        assert!(!import_vitdaily_keys(&ours, &vit).unwrap(), "vitdaily 키가 없으면 옮기지 않는다");
        vit.set(VITDAILY_KEYS.0, "ak").unwrap();
        vit.set(VITDAILY_KEYS.1, "sk").unwrap();
        assert!(import_vitdaily_keys(&ours, &vit).unwrap());
        let c = load_credentials(&ours).unwrap().unwrap();
        assert_eq!((c.access_key.as_str(), c.secret_key.as_str()), ("ak", "sk"));
        vit.set(VITDAILY_KEYS.0, "other").unwrap();
        assert!(!import_vitdaily_keys(&ours, &vit).unwrap(), "이미 있으면 덮지 않는다");
    }
}
