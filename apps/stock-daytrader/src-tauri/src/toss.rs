//! 토스증권 Open API 미장 브로커. 엔드포인트·필드는 https://openapi.tossinvest.com/openapi-docs/latest/openapi.json 기준이다.
//! 계좌에는 자동매매와 무관한 보유분이 함께 있으므로, 엔진은 자기가 낸 주문의 체결 장부(`toss_ledger.json`)만 자기 보유로 본다.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveTime};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::broker::{Balance, Broker, Fill, MinuteBars, Position, Rejected, Side};
use crate::config::Market;
use crate::events::Level;
use crate::kis::KeyStore;
use crate::strategy::Bar;

const BASE_URL: &str = "https://openapi.tossinvest.com";
/// 키체인 서비스 `stock-daytrader` 안의 토스 키 묶음 계정 이름
pub const TOSS_ACCOUNT: &str = "toss";
const TOKEN_FILE: &str = "toss_token.json";
const LEDGER_FILE: &str = "toss_ledger.json";
const NO_LATENCY: u64 = u64::MAX;

/// 토스 Open API 키 묶음. 키체인 항목 하나에 JSON으로 저장한다.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct TossCredentials {
    pub client_id: String,
    pub client_secret: String,
    /// 토스 계좌번호. 숫자만 비교해 계좌 식별 키(accountSeq)를 찾는다.
    pub account_no: String,
}

/// 묶음이 없으면 `None`, 깨졌으면 오류(값은 오류에 넣지 않는다).
pub fn load_credentials(store: &dyn KeyStore) -> anyhow::Result<Option<TossCredentials>> {
    store.get(TOSS_ACCOUNT)?.map(|v| serde_json::from_str(&v).map_err(|_| anyhow!("키체인 토스 키 묶음 형식 오류"))).transpose()
}

pub fn save_credentials(store: &dyn KeyStore, c: &TossCredentials) -> anyhow::Result<()> {
    store.set(TOSS_ACCOUNT, &serde_json::to_string(c)?)
}

/// 키를 바꾸면 예전 키로 받은 토큰을 지운다.
pub fn token_path(engine_dir: &Path) -> PathBuf {
    engine_dir.join(TOKEN_FILE)
}

fn dec(v: &Value, k: &str) -> anyhow::Result<f64> {
    match &v[k] {
        Value::String(s) => s.trim().parse::<f64>().with_context(|| format!("{k}={s:?}")),
        Value::Number(n) => n.as_f64().ok_or_else(|| anyhow!("{k}={n}")),
        other => bail!("{k} 없음({other})"),
    }
}

/// 1주 단위 수량. 엔진 주문은 정수 주만 낸다.
fn whole(v: &Value, k: &str) -> anyhow::Result<u64> {
    let q = dec(v, k)?;
    if q < 0.0 || q.fract() != 0.0 {
        bail!("{k}={q}: 1주 단위가 아닌 수량");
    }
    Ok(q as u64)
}

fn time_field(v: &Value, k: &str) -> anyhow::Result<DateTime<FixedOffset>> {
    let s = v[k].as_str().ok_or_else(|| anyhow!("{k} 없음"))?;
    DateTime::parse_from_rfc3339(s).with_context(|| format!("{k}={s:?}"))
}

/// 응답 본문을 해석한다. 4xx 오류 봉투는 확실한 거부(`Rejected`), 그 밖의 실패는 결과 불명이다.
pub(crate) fn parse_body(status: u16, text: &str) -> anyhow::Result<Value> {
    if (200..300).contains(&status) {
        return if text.trim().is_empty() { Ok(Value::Null) } else { serde_json::from_str(text).context("응답 해석 실패") };
    }
    let err = serde_json::from_str::<Value>(text).ok().map(|v| v["error"].clone()).filter(Value::is_object);
    let Some(err) = err else { bail!("HTTP {status}") };
    let why = format!("{}: {}", err["code"].as_str().unwrap_or("?"), err["message"].as_str().unwrap_or(""));
    if (400..500).contains(&status) && status != 429 {
        return Err(Rejected(why).into());
    }
    bail!("HTTP {status} {why}")
}

/// 정규장 마감(거래소 시간이라 설정값이 아니다). 조기 마감일은 그 뒤 봉이 오지 않는다.
fn regular_close() -> NaiveTime {
    NaiveTime::from_hms_opt(16, 0, 0).expect("valid time")
}

/// 미국 동부 날짜 `date`의 정규장 1분봉만 시작 시각 오름차순으로 돌려준다. 토스 분봉 시각은 봉 종료 시각이다.
pub(crate) fn parse_candles(v: &Value, date: NaiveDate) -> anyhow::Result<Vec<Bar>> {
    let rows = v["result"]["candles"].as_array().ok_or_else(|| anyhow!("candles 없음"))?;
    let mut bars = BTreeMap::new();
    for r in rows {
        let start = Market::Us.localize(time_field(r, "timestamp")?) - chrono::Duration::minutes(1);
        let time = start.time();
        if start.date_naive() != date || time < Market::Us.open() || time >= regular_close() {
            continue;
        }
        let volume = dec(r, "volume")?.max(0.0).floor() as u64;
        bars.insert(time, Bar { time, open: dec(r, "openPrice")?, high: dec(r, "highPrice")?, low: dec(r, "lowPrice")?, close: dec(r, "closePrice")?, volume });
    }
    Ok(bars.into_values().collect())
}

/// 장 운영 정보의 오늘이 `date`이고 정규장이 있으면 거래일이다.
pub(crate) fn parse_trading_day(v: &Value, date: NaiveDate) -> anyhow::Result<bool> {
    let today = &v["result"]["today"];
    let got = today["date"].as_str().ok_or_else(|| anyhow!("today.date 없음"))?;
    if got.parse::<NaiveDate>().with_context(|| format!("today.date={got:?}"))? != date {
        bail!("{date} 장 운영 정보가 아닌 {got} 응답");
    }
    Ok(today["regularMarket"].is_object())
}

/// 주문 상세의 누적 체결 상태
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct OrderSnapshot {
    pub filled: u64,
    pub amount: f64,
    pub filled_at: Option<DateTime<FixedOffset>>,
    pub done: bool,
}

pub(crate) fn parse_order_detail(v: &Value) -> anyhow::Result<OrderSnapshot> {
    let r = &v["result"];
    let status = r["status"].as_str().ok_or_else(|| anyhow!("status 없음"))?;
    let e = &r["execution"];
    let filled = whole(e, "filledQuantity")?;
    let amount = match filled {
        0 => 0.0,
        _ => dec(e, "filledAmount").or_else(|_| Ok::<_, anyhow::Error>(dec(e, "averageFilledPrice")? * filled as f64))?,
    };
    let filled_at = (filled > 0).then(|| time_field(e, "filledAt")).transpose()?;
    // 정정·취소 거부(CANCEL_REJECTED 등)는 원주문이 살아 있을 수 있어 종결로 보지 않는다.
    let done = matches!(status, "FILLED" | "CANCELED" | "REJECTED" | "REPLACED");
    Ok(OrderSnapshot { filled, amount, filled_at, done })
}

/// 보유 주식 조회의 미국 종목과 미국 종목 평가금액 합계(달러)
pub(crate) fn parse_holdings(v: &Value) -> anyhow::Result<(Vec<Held>, f64)> {
    let r = &v["result"];
    let items = r["items"].as_array().ok_or_else(|| anyhow!("items 없음"))?;
    let mut held = Vec::new();
    for i in items.iter().filter(|i| i["marketCountry"].as_str() == Some("US")) {
        held.push(Held {
            code: i["symbol"].as_str().ok_or_else(|| anyhow!("symbol 없음"))?.to_string(),
            name: i["name"].as_str().unwrap_or_default().to_string(),
            qty: dec(i, "quantity")?,
            last: dec(i, "lastPrice")?,
        });
    }
    let total = match &r["marketValue"]["amount"]["usd"] {
        Value::Null => 0.0,
        _ => dec(&r["marketValue"]["amount"], "usd")?,
    };
    Ok((held, total))
}

/// 엔진이 낸 주문 하나와 지금까지 장부에 반영한 누적 체결. 보내기 전에 적어 두고, 결과를 모르면 `id`가 빈 채로 남는다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct OwnedOrder {
    /// 토스 주문번호. 빈 값이면 아직 주문 목록에서 찾지 못한 결과 불명 주문이다.
    pub id: String,
    #[serde(default)]
    pub qty: u64,
    /// 보낸 지정가("80.25")
    #[serde(default)]
    pub price: String,
    #[serde(default)]
    pub placed_at: Option<DateTime<FixedOffset>>,
    pub code: String,
    pub side: Side,
    /// 주문한 미국 동부 날짜
    pub date: NaiveDate,
    pub filled: u64,
    pub amount: f64,
    pub filled_at: Option<NaiveTime>,
    pub done: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Lot {
    pub qty: u64,
    pub avg_price: f64,
}

/// 자동매매가 산 수량 장부. 계좌의 다른 보유분과 섞지 않으려고 엔진 주문의 체결만 반영한다.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Ledger {
    pub orders: Vec<OwnedOrder>,
    pub lots: BTreeMap<String, Lot>,
}

/// 계좌 보유 종목 한 줄(미국 종목만)
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Held {
    pub code: String,
    pub name: String,
    pub qty: f64,
    pub last: f64,
}

/// 결과 불명 주문 `u`와 종목·방향·수량·지정가가 같고 보낸 뒤(1분 여유) 접수된 주문 중 장부에 없는 가장 이른 주문번호
pub(crate) fn match_unresolved(list: &Value, u: &OwnedOrder, known: &[String]) -> Option<String> {
    let earliest = u.placed_at? - chrono::Duration::minutes(1);
    let price: f64 = u.price.parse().ok()?;
    let side = match u.side {
        Side::Buy => "BUY",
        Side::Sell => "SELL",
    };
    list["result"]["orders"]
        .as_array()?
        .iter()
        .filter(|o| o["symbol"].as_str() == Some(u.code.as_str()) && o["side"].as_str() == Some(side))
        .filter(|o| dec(o, "quantity").ok() == Some(u.qty as f64) && dec(o, "price").is_ok_and(|p| (p - price).abs() < 0.0005))
        .filter_map(|o| Some((time_field(o, "orderedAt").ok()?, o["orderId"].as_str()?)))
        .filter(|(at, id)| *at >= earliest && !known.iter().any(|k| k == id))
        .min_by_key(|(at, _)| *at)
        .map(|(_, id)| id.to_string())
}

impl Ledger {
    /// 지난 날짜 주문은 장 마감 뒤 자동 취소되므로 종결로 본다. 끝내 찾지 못한 결과 불명 주문은 지우고 알릴 문구를 돌려준다.
    pub fn close_past(&mut self, today: NaiveDate) -> Vec<String> {
        let mut notes = Vec::new();
        self.orders.retain_mut(|o| {
            if o.date >= today {
                return true;
            }
            if o.id.is_empty() {
                notes.push(format!("{} 결과 불명 {:?} 주문({}주 @{})을 주문 목록에서 찾지 못해 장부에서 뺍니다. 토스 앱에서 확인하세요", o.code, o.side, o.qty, o.price));
                return false;
            }
            o.done = true;
            true
        });
        notes
    }

    /// 주문 상세를 반영한다. 늘어난 체결만 보유 수량·평단에 더하거나 뺀다.
    pub fn apply(&mut self, id: &str, s: &OrderSnapshot) {
        let Some(o) = self.orders.iter_mut().find(|o| o.id == id) else { return };
        if s.filled > o.filled {
            let (dq, damt) = (s.filled - o.filled, s.amount - o.amount);
            let lot = self.lots.entry(o.code.clone()).or_default();
            match o.side {
                Side::Buy => {
                    lot.avg_price = (lot.avg_price * lot.qty as f64 + damt) / (lot.qty + dq) as f64;
                    lot.qty += dq;
                }
                Side::Sell => lot.qty = lot.qty.saturating_sub(dq),
            }
            if lot.qty == 0 {
                self.lots.remove(&o.code);
            }
            (o.filled, o.amount) = (s.filled, s.amount);
            o.filled_at = s.filled_at.map(|t| Market::Us.localize(t).time());
        }
        o.done = s.done;
    }

    /// `date`(미국 동부)에 낸 엔진 주문의 누적 체결
    pub fn fills(&self, date: NaiveDate) -> Vec<Fill> {
        self.orders
            .iter()
            .filter(|o| o.date == date && o.filled > 0)
            .map(|o| Fill { side: o.side, code: o.code.clone(), qty: o.filled, price: o.amount / o.filled as f64, time: o.filled_at.unwrap_or(NaiveTime::MIN) })
            .collect()
    }

    /// 장부 수량과 계좌 수량 중 작은 쪽을 엔진 보유분으로 본다. 계좌가 장부보다 적고 그 종목에 미종결·오늘(`today`, 미국 동부) 엔진 주문이
    /// 없으면 장부를 계좌에 맞추고 알릴 문구를 돌려준다. 오늘 체결분은 잔고 반영이 늦을 수 있어 줄이지 않는다.
    pub fn owned_on(&mut self, held: &[Held], today: NaiveDate) -> (Vec<Position>, Vec<String>) {
        let (mut positions, mut notes) = (Vec::new(), Vec::new());
        for (code, lot) in self.lots.iter_mut() {
            let h = held.iter().find(|h| &h.code == code);
            let actual = h.map_or(0, |h| h.qty.max(0.0).floor() as u64);
            let recent = self.orders.iter().any(|o| &o.code == code && (!o.done || o.date == today));
            if actual < lot.qty && !recent {
                notes.push(format!("{code} 계좌 보유({actual}주)가 자동매매 장부({}주)보다 적어 {actual}주만 자동매매 보유로 봅니다", lot.qty));
                lot.qty = actual;
            }
            let qty = lot.qty.min(actual);
            if let (Some(h), true) = (h, qty > 0) {
                positions.push(Position { code: code.clone(), name: h.name.clone(), qty, avg_price: lot.avg_price, current_price: h.last, eval_krw: qty as f64 * h.last });
            }
        }
        self.lots.retain(|_, l| l.qty > 0);
        (positions, notes)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TossToken {
    access_token: String,
    expires_at: DateTime<FixedOffset>,
}

pub struct TossClient {
    http: reqwest::Client,
    creds: TossCredentials,
    account_seq: Mutex<Option<i64>>,
    token: Mutex<Option<TossToken>>,
    /// 미장 실전 엔진 폴더. 토큰·장부·이벤트를 여기에 둔다.
    dir: PathBuf,
    ledger: Mutex<Ledger>,
    index_code: String,
    limit_offset_pct: f64,
    rate_limit_retries: u32,
    rate_limit_backoff: Duration,
    last_latency_ms: AtomicU64,
}

impl TossClient {
    /// 장부 파일이 깨졌으면 시작하지 않는다(엔진 보유분을 잃으면 정리하지 못한다).
    pub fn new(creds: TossCredentials, dir: PathBuf, index_code: String, limit_offset_pct: f64, rate_limit_retries: u32, rate_limit_backoff: Duration) -> anyhow::Result<Self> {
        let ledger = crate::storage::read_json::<Ledger>(&dir.join(LEDGER_FILE)).context("자동매매 장부(toss_ledger.json)를 읽지 못함")?.unwrap_or_default();
        Ok(Self {
            http: reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?,
            creds,
            account_seq: Mutex::new(None),
            token: Mutex::new(None),
            dir,
            ledger: Mutex::new(ledger),
            index_code,
            limit_offset_pct,
            rate_limit_retries,
            rate_limit_backoff,
            last_latency_ms: AtomicU64::new(NO_LATENCY),
        })
    }

    /// 엔진 시작 전 인증과 계좌 확인
    pub async fn check_connection(&self) -> anyhow::Result<()> {
        self.account_seq().await.map(drop).context("토스 인증·계좌 확인 실패")
    }

    /// 클라이언트당 유효 토큰이 하나라 재발급하면 이전 토큰이 무효가 된다. 만료 5분 전까지 파일 캐시를 재사용한다.
    async fn token(&self) -> anyhow::Result<String> {
        let mut slot = self.token.lock().await;
        let path = token_path(&self.dir);
        if slot.is_none() {
            *slot = crate::storage::read_json::<TossToken>(&path).unwrap_or_else(|e| {
                log::warn!("toss token cache unreadable, reissuing: {e:#}");
                None
            });
        }
        let fresh_until = chrono::Utc::now() + chrono::Duration::minutes(5);
        if let Some(t) = slot.as_ref().filter(|t| t.expires_at > fresh_until) {
            return Ok(t.access_token.clone());
        }
        let form = [("grant_type", "client_credentials"), ("client_id", self.creds.client_id.as_str()), ("client_secret", self.creds.client_secret.as_str())];
        let res = self.http.post(format!("{BASE_URL}/oauth2/token")).form(&form).send().await.map_err(reqwest::Error::without_url).context("토스 토큰 발급")?;
        let status = res.status();
        let body: Value = serde_json::from_str(&res.text().await?).with_context(|| format!("토스 토큰 HTTP {status}"))?;
        if !status.is_success() {
            // ip-not-allowed 는 OAuth2 형식의 access_denied 로 온다.
            bail!("토스 토큰 HTTP {status} {} {}", body["error"].as_str().unwrap_or(""), body["error_description"].as_str().unwrap_or(""));
        }
        let access_token = body["access_token"].as_str().ok_or_else(|| anyhow!("access_token 없음"))?.to_string();
        let expires_in = body["expires_in"].as_i64().ok_or_else(|| anyhow!("expires_in 없음"))?;
        let t = TossToken { access_token, expires_at: (chrono::Utc::now() + chrono::Duration::seconds(expires_in)).fixed_offset() };
        crate::kis::write_secret_json(&path, &t)?;
        log::info!("toss token issued, expires {}", t.expires_at);
        *slot = Some(t.clone());
        Ok(t.access_token)
    }

    async fn drop_token(&self) {
        *self.token.lock().await = None;
        let _ = std::fs::remove_file(token_path(&self.dir));
    }

    /// 등록한 계좌번호와 숫자가 같은 계좌의 식별 키
    async fn account_seq(&self) -> anyhow::Result<i64> {
        if let Some(seq) = *self.account_seq.lock().await {
            return Ok(seq);
        }
        let v = self.call(Method::GET, "/api/v1/accounts", &[], None, false).await?;
        let digits = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
        let want = digits(&self.creds.account_no);
        let seq = v["result"]
            .as_array()
            .ok_or_else(|| anyhow!("계좌 목록 없음"))?
            .iter()
            .find(|a| a["accountNo"].as_str().is_some_and(|n| digits(n) == want))
            .and_then(|a| a["accountSeq"].as_i64())
            .ok_or_else(|| anyhow!("등록한 토스 계좌번호와 같은 종합매매 계좌가 없습니다"))?;
        *self.account_seq.lock().await = Some(seq);
        Ok(seq)
    }

    /// 한도 초과(429)는 Retry-After 만큼 기다려 다시 보내고, 토큰 만료·무효(401)는 한 번 재발급해 다시 보낸다.
    async fn call(&self, method: Method, path: &str, query: &[(&str, String)], body: Option<&Value>, account: bool) -> anyhow::Result<Value> {
        let (mut reissued, mut attempt) = (false, 0);
        loop {
            let token = self.token().await?;
            let mut req = self.http.request(method.clone(), format!("{BASE_URL}{path}")).bearer_auth(token).query(query);
            if account {
                req = req.header("X-Tossinvest-Account", Box::pin(self.account_seq()).await?.to_string());
            }
            if let Some(b) = body {
                req = req.json(b);
            }
            let start = Instant::now();
            let res = req.send().await.map_err(reqwest::Error::without_url).with_context(|| format!("토스 {path}"))?;
            let status = res.status().as_u16();
            let retry_after = res.headers().get("retry-after").and_then(|v| v.to_str().ok()?.trim().parse::<u64>().ok());
            let text = res.text().await.map_err(reqwest::Error::without_url).with_context(|| format!("토스 {path}"))?;
            if status == 429 && attempt < self.rate_limit_retries {
                attempt += 1;
                let wait = retry_after.map_or(self.rate_limit_backoff, Duration::from_secs);
                let msg = format!("토스 {path} 초당 호출 한도 초과, {}ms 후 재시도 ({attempt}/{})", wait.as_millis(), self.rate_limit_retries);
                log::warn!("{msg}");
                crate::runtime::record_event(&self.dir, Level::Warn, "Broker API", &msg, None);
                tokio::time::sleep(wait).await;
                continue;
            }
            if status == 401 && !reissued {
                reissued = true;
                self.drop_token().await;
                continue;
            }
            let v = parse_body(status, &text).with_context(|| format!("토스 {path}"))?;
            self.last_latency_ms.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
            return Ok(v);
        }
    }

    async fn bars(&self, code: &str) -> anyhow::Result<Vec<Bar>> {
        let q = [("symbol", code.to_string()), ("interval", "1m".to_string()), ("count", "200".to_string())];
        parse_candles(&self.call(Method::GET, "/api/v1/candles", &q, None, false).await?, Market::Us.now().date_naive())
    }

    async fn price(&self, code: &str) -> anyhow::Result<f64> {
        let v = self.call(Method::GET, "/api/v1/prices", &[("symbols", code.to_string())], None, false).await?;
        let row = v["result"].as_array().and_then(|r| r.iter().find(|r| r["symbol"].as_str() == Some(code))).ok_or_else(|| anyhow!("{code} 현재가 없음"))?;
        let last = dec(row, "lastPrice")?;
        if last.is_nan() || last <= 0.0 {
            bail!("{code} 현재가 없음: {last}");
        }
        Ok(last)
    }

    /// 즉시 체결용 지정가 주문. 보내기 전에 장부에 적어 두고, 결과를 모르면 같은 멱등키로 한 번 다시 보내 앞 주문의 번호를 받는다.
    /// 그래도 모르면 번호 없이 장부에 남겨 다음 동기화 때 주문 목록에서 찾는다.
    async fn order(&self, side: Side, code: &str, qty: u64) -> anyhow::Result<String> {
        let price = limit_price(side, self.price(code).await?, self.limit_offset_pct)?;
        let now = Market::Us.now();
        let client_order_id = format!("sd-{}", chrono::Utc::now().timestamp_micros());
        let intent = OwnedOrder {
            id: String::new(), qty, price: price.clone(), placed_at: Some(now), code: code.to_string(), side,
            date: now.date_naive(), filled: 0, amount: 0.0, filled_at: None, done: false,
        };
        {
            let mut ledger = self.ledger.lock().await;
            ledger.orders.push(intent.clone());
            // 적어 두지 못하면 체결을 놓칠 수 있으므로 보내지 않는다.
            if let Err(e) = self.save(&ledger) {
                ledger.orders.pop();
                return Err(Rejected(format!("장부 저장 실패로 주문하지 않음: {e:#}")).into());
            }
        }
        let body = json!({
            "clientOrderId": client_order_id, "symbol": code, "side": match side { Side::Buy => "BUY", Side::Sell => "SELL" },
            "orderType": "LIMIT", "timeInForce": "DAY", "quantity": qty.to_string(), "price": price,
        });
        let sent = match self.call(Method::POST, "/api/v1/orders", &[], Some(&body), true).await {
            Err(e) if e.downcast_ref::<Rejected>().is_none() => {
                let msg = format!("주문 결과를 몰라 같은 주문번호로 다시 확인합니다({side:?} {code} {qty}주)");
                crate::runtime::record_event(&self.dir, Level::Warn, "Broker API", &msg, Some(format!("{e:#}")));
                match self.call(Method::POST, "/api/v1/orders", &[], Some(&body), true).await {
                    // 앞 요청이 아직 처리 중이면 거부가 아니라 결과 불명이다.
                    Err(e) if e.downcast_ref::<Rejected>().is_some_and(|r| r.0.starts_with("request-in-progress")) => Err(anyhow!("{e:#}")),
                    r => r,
                }
            }
            r => r,
        };
        let mut ledger = self.ledger.lock().await;
        // 그사이 동기화가 주문 목록에서 찾아 번호를 붙였을 수 있어 번호를 빼고 찾는다.
        let pos = ledger.orders.iter().position(|o| o.placed_at == intent.placed_at && o.code == intent.code && o.side == intent.side);
        let result = match (sent, pos) {
            (Ok(v), Some(i)) => match v["result"]["orderId"].as_str() {
                Some(id) => {
                    ledger.orders[i].id = id.to_string();
                    Ok(id.to_string())
                }
                None => Err(anyhow!("orderId 없음")),
            },
            (Err(e), Some(i)) if e.downcast_ref::<Rejected>().is_some() => {
                ledger.orders.remove(i);
                Err(e)
            }
            (r, _) => r.and_then(|_| Err(anyhow!("장부에서 보낸 주문을 찾지 못함"))),
        };
        if let Err(e) = self.save(&ledger) {
            // 메모리 장부에는 남아 있어 다음 저장 때 기록된다.
            log::error!("ledger save failed after order: {e:#}");
        }
        if let Ok(id) = &result {
            log::info!("toss order {side:?} {code} x{qty} @{price} accepted: {id}");
        }
        result
    }

    fn save(&self, ledger: &Ledger) -> anyhow::Result<()> {
        crate::storage::write_json_atomic(&self.dir.join(LEDGER_FILE), ledger).context("자동매매 장부 저장 실패")
    }

    /// 결과 불명 주문을 주문 목록(진행 중·종료)에서 찾는다.
    async fn resolve(&self, u: &OwnedOrder, known: &[String]) -> anyhow::Result<Option<String>> {
        let placed = u.placed_at.ok_or_else(|| anyhow!("결과 불명 주문에 보낸 시각이 없음"))?.with_timezone(&crate::clock::kst());
        let day = placed.date_naive();
        let range = [("symbol", u.code.clone()), ("from", day.to_string()), ("to", (day + chrono::Duration::days(1)).to_string())];
        for status in ["OPEN", "CLOSED"] {
            let mut q = range.to_vec();
            q.extend([("status", status.to_string()), ("limit", "100".to_string())]);
            let v = self.call(Method::GET, "/api/v1/orders", &q, None, true).await?;
            if let Some(id) = match_unresolved(&v, u, known) {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// 결과 불명 주문을 찾아 잇고, 미종결 엔진 주문의 상세를 읽어 장부에 반영한다. 지난 날짜 주문은 종결로 보고 오래된 것은 지운다.
    async fn sync(&self, ledger: &mut Ledger) -> anyhow::Result<()> {
        let before = ledger.clone();
        let today = Market::Us.now().date_naive();
        let result = self.sync_orders(ledger, today).await;
        for n in ledger.close_past(today) {
            log::warn!("{n}");
            crate::runtime::record_event(&self.dir, Level::Warn, "Broker API", &n, None);
        }
        ledger.orders.retain(|o| !o.done || o.date >= today);
        if *ledger != before {
            self.save(ledger)?;
        }
        result
    }

    async fn sync_orders(&self, ledger: &mut Ledger, today: NaiveDate) -> anyhow::Result<()> {
        for i in 0..ledger.orders.len() {
            if ledger.orders[i].id.is_empty() {
                let known: Vec<String> = ledger.orders.iter().map(|o| o.id.clone()).filter(|id| !id.is_empty()).collect();
                match self.resolve(&ledger.orders[i], &known).await.context("결과 불명 주문 확인 실패")? {
                    Some(id) => ledger.orders[i].id = id,
                    None => continue,
                }
            }
            let o = &ledger.orders[i];
            if o.done || o.id.is_empty() {
                continue;
            }
            let id = o.id.clone();
            match self.call(Method::GET, &format!("/api/v1/orders/{id}"), &[], None, true).await.and_then(|v| parse_order_detail(&v)) {
                Ok(s) => ledger.apply(&id, &s),
                // 주문을 찾을 수 없는 등 확실한 거부는 다시 물어도 같으므로 추적을 멈춘다(계좌를 바꾼 경우 등).
                Err(e) if e.downcast_ref::<Rejected>().is_some() && ledger.orders[i].date <= today => {
                    let msg = format!("엔진 주문 {} {} 상세를 조회할 수 없어 장부 추적을 멈춥니다. 토스 앱에서 체결을 확인하세요", ledger.orders[i].code, id);
                    log::warn!("{msg}");
                    crate::runtime::record_event(&self.dir, Level::Warn, "Broker API", &msg, Some(format!("{e:#}")));
                    ledger.orders[i].done = true;
                }
                Err(e) => return Err(e.context("엔진 주문 체결 조회 실패")),
            }
        }
        Ok(())
    }

    async fn usd_krw(&self) -> Option<f64> {
        let q = [("baseCurrency", "USD".to_string()), ("quoteCurrency", "KRW".to_string())];
        match self.call(Method::GET, "/api/v1/exchange-rate", &q, None, false).await.and_then(|v| dec(&v["result"], "rate")) {
            Ok(r) if r > 0.0 => Some(r),
            Ok(_) => None,
            Err(e) => {
                log::warn!("toss exchange rate unavailable: {e:#}");
                None
            }
        }
    }
}

/// 즉시 체결용 지정가. 매수는 현재가 × (1 + offset%)를 센트 올림, 매도는 × (1 − offset%)를 센트 내림.
pub(crate) fn limit_price(side: Side, last: f64, offset_pct: f64) -> anyhow::Result<String> {
    if !(last.is_finite() && last > 0.0) {
        bail!("현재가가 올바르지 않아 지정가를 정하지 못함: {last}");
    }
    // 1e-6센트 여유: 10.00 × 1.0 이 10.000000001 로 계산돼 한 센트 올라가지 않게 한다.
    let cents = match side {
        Side::Buy => (last * (100.0 + offset_pct) - 1e-6).ceil(),
        Side::Sell => (last * (100.0 - offset_pct) + 1e-6).floor(),
    } as u64;
    Ok(format!("{}.{:02}", cents / 100, cents % 100))
}

impl Broker for TossClient {
    async fn is_trading_day(&self, date: NaiveDate) -> anyhow::Result<bool> {
        let v = self.call(Method::GET, "/api/v1/market-calendar/US", &[("date", date.to_string())], None, false).await?;
        parse_trading_day(&v, date)
    }

    async fn minute_bars(&self, code: &str) -> anyhow::Result<MinuteBars> {
        // 미장 종목명은 그 엔진 설정 매핑(us.engines.*.mapping)의 name 을 쓴다.
        Ok(MinuteBars { name: String::new(), bars: self.bars(code).await? })
    }

    async fn index_minute_bars(&self) -> anyhow::Result<Vec<Bar>> {
        self.bars(&self.index_code).await
    }

    async fn market_buy(&self, code: &str, qty: u64) -> anyhow::Result<String> {
        self.order(Side::Buy, code, qty).await
    }

    async fn market_sell(&self, code: &str, qty: u64) -> anyhow::Result<String> {
        self.order(Side::Sell, code, qty).await
    }

    async fn cancel_order(&self, order_id: &str) -> anyhow::Result<()> {
        self.call(Method::POST, &format!("/api/v1/orders/{order_id}/cancel"), &[], Some(&json!({})), true).await?;
        log::info!("toss cancel requested for {order_id}");
        Ok(())
    }

    /// 보유 종목은 자동매매 장부 수량만, 예수금·총평가는 토스 계좌 전체(미국 주식·달러) 기준이다.
    async fn balance(&self) -> anyhow::Result<Balance> {
        let mut ledger = self.ledger.lock().await;
        self.sync(&mut ledger).await?;
        let (held, stock_usd) = parse_holdings(&self.call(Method::GET, "/api/v1/holdings", &[], None, true).await?)?;
        let cash = dec(&self.call(Method::GET, "/api/v1/buying-power", &[("currency", "USD".to_string())], None, true).await?["result"], "cashBuyingPower")?;
        let (positions, notes) = ledger.owned_on(&held, Market::Us.now().date_naive());
        if !notes.is_empty() {
            self.save(&ledger)?;
        }
        drop(ledger);
        for n in notes {
            log::warn!("{n}");
            crate::runtime::record_event(&self.dir, Level::Warn, "Broker API", &n, None);
        }
        Ok(Balance { positions, cash_krw: cash, total_eval_krw: cash + stock_usd, fx_krw: self.usd_krw().await })
    }

    fn api_latency_ms(&self) -> Option<u64> {
        Some(self.last_latency_ms.load(Ordering::Relaxed)).filter(|&ms| ms != NO_LATENCY)
    }

    async fn last_price(&self, code: &str) -> anyhow::Result<f64> {
        self.price(code).await
    }

    async fn today_fills(&self) -> anyhow::Result<Vec<Fill>> {
        let mut ledger = self.ledger.lock().await;
        self.sync(&mut ledger).await?;
        Ok(ledger.fills(Market::Us.now().date_naive()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::Rejected;
    use serde_json::json;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn t(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    fn candle(ts: &str, close: &str) -> Value {
        json!({"timestamp": ts, "openPrice": "10", "highPrice": "11", "lowPrice": "9", "closePrice": close, "volume": "100", "currency": "USD"})
    }

    #[test]
    fn candles_keep_regular_session_of_new_york_date_by_start_time() {
        // 2026-12-07(월) 동부 09:31 종료봉 = KST 12-07 23:31. 최신순으로 온다.
        let v = json!({"result": {"candles": [
            candle("2026-12-08T06:01:00+09:00", "13"), // 16:01 종료 = 애프터마켓
            candle("2026-12-07T23:32:00+09:00", "12"),
            candle("2026-12-07T23:31:00+09:00", "11"),
            candle("2026-12-07T23:30:00+09:00", "10"), // 09:29 시작 = 프리마켓
        ], "nextBefore": null}});
        let bars = parse_candles(&v, d(2026, 12, 7)).unwrap();
        assert_eq!(bars.iter().map(|b| (b.time, b.close)).collect::<Vec<_>>(), [(t(9, 30), 11.0), (t(9, 31), 12.0)]);
        assert_eq!((bars[0].open, bars[0].high, bars[0].low, bars[0].volume), (10.0, 11.0, 9.0, 100));
        assert!(parse_candles(&json!({"result": {}}), d(2026, 12, 7)).is_err(), "candles 없으면 실패");
    }

    #[test]
    fn trading_day_needs_regular_market_on_that_date() {
        let open = json!({"result": {"today": {"date": "2026-12-07", "regularMarket": {"startTime": "2026-12-07T23:30:00+09:00", "endTime": "2026-12-08T06:00:00+09:00"}}}});
        assert!(parse_trading_day(&open, d(2026, 12, 7)).unwrap());
        let holiday = json!({"result": {"today": {"date": "2026-12-25", "dayMarket": null, "preMarket": null, "regularMarket": null, "afterMarket": null}}});
        assert!(!parse_trading_day(&holiday, d(2026, 12, 25)).unwrap());
        assert!(parse_trading_day(&open, d(2026, 12, 8)).is_err(), "다른 날짜 응답은 판단하지 않는다");
    }

    #[test]
    fn client_errors_are_rejections_and_server_errors_are_unknown() {
        assert_eq!(parse_body(200, r#"{"result": {"orderId": "a"}}"#).unwrap()["result"]["orderId"], "a");
        let rejected = parse_body(422, r#"{"error": {"code": "insufficient-buying-power", "message": "주문 가능 금액이 부족합니다."}}"#).unwrap_err();
        let r = rejected.downcast_ref::<Rejected>().expect("4xx 오류 봉투는 확실한 거부");
        assert!(r.0.contains("insufficient-buying-power"));
        let unknown = parse_body(500, r#"{"error": {"code": "internal-error", "message": "x"}}"#).unwrap_err();
        assert!(unknown.downcast_ref::<Rejected>().is_none(), "5xx는 결과 불명");
    }

    fn snap(filled: u64, amount: f64, done: bool) -> OrderSnapshot {
        let at = DateTime::parse_from_rfc3339("2026-12-07T23:36:05+09:00").unwrap();
        OrderSnapshot { filled, amount, filled_at: (filled > 0).then_some(at), done }
    }

    fn order(id: &str, code: &str, side: Side) -> OwnedOrder {
        OwnedOrder { id: id.into(), qty: 0, price: String::new(), placed_at: None, code: code.into(), side, date: d(2026, 12, 7), filled: 0, amount: 0.0, filled_at: None, done: false }
    }

    fn listed(id: &str, side: &str, qty: &str, price: &str, at: &str) -> Value {
        json!({"orderId": id, "symbol": "TQQQ", "side": side, "orderType": "LIMIT", "timeInForce": "DAY", "status": "FILLED",
               "price": price, "quantity": qty, "currency": "USD", "orderedAt": at, "execution": {"filledQuantity": qty}})
    }

    #[test]
    fn unresolved_order_matches_same_order_sent_after_it() {
        let placed = DateTime::parse_from_rfc3339("2026-12-07T23:35:00+09:00").unwrap();
        let u = OwnedOrder { qty: 5, price: "80.25".into(), placed_at: Some(placed), ..order("", "TQQQ", Side::Buy) };
        let list = json!({"result": {"orders": [
            listed("manual", "BUY", "5", "80.30", "2026-12-07T23:35:01+09:00"),
            listed("before", "BUY", "5", "80.25", "2026-12-07T23:20:00+09:00"),
            listed("known", "BUY", "5", "80.25", "2026-12-07T23:35:01+09:00"),
            listed("mine", "BUY", "5", "80.250", "2026-12-07T23:35:02+09:00"),
        ]}});
        assert_eq!(match_unresolved(&list, &u, &["known".to_string()]).as_deref(), Some("mine"));
        let sell = OwnedOrder { side: Side::Sell, ..u };
        assert_eq!(match_unresolved(&list, &sell, &[]), None, "방향이 다르면 엔진 주문이 아니다");
    }

    #[test]
    fn past_orders_close_and_unresolved_ones_drop() {
        let mut l = Ledger { orders: vec![order("b1", "TQQQ", Side::Buy), order("", "TQQQ", Side::Sell), order("t1", "TQQQ", Side::Buy)], ..Default::default() };
        l.orders[2].date = d(2026, 12, 8);
        let notes = l.close_past(d(2026, 12, 8));
        assert_eq!(l.orders.iter().map(|o| (o.id.as_str(), o.done)).collect::<Vec<_>>(), [("b1", true), ("t1", false)]);
        assert_eq!(notes.len(), 1, "찾지 못한 결과 불명 주문은 알린다");
    }

    #[test]
    fn ledger_adds_only_new_fills_and_reports_todays_fills() {
        let mut l = Ledger { orders: vec![order("b1", "TQQQ", Side::Buy)], ..Default::default() };
        l.apply("b1", &snap(3, 300.0, false));
        l.apply("b1", &snap(3, 300.0, false));
        l.apply("b1", &snap(5, 510.0, true));
        assert_eq!(l.lots["TQQQ"], Lot { qty: 5, avg_price: 102.0 }, "같은 누적은 다시 더하지 않는다");
        assert!(l.orders[0].done);
        l.orders.push(order("s1", "TQQQ", Side::Sell));
        l.apply("s1", &snap(2, 210.0, true));
        assert_eq!(l.lots["TQQQ"], Lot { qty: 3, avg_price: 102.0 });
        assert_eq!(l.fills(d(2026, 12, 7)), [
            Fill { side: Side::Buy, code: "TQQQ".into(), qty: 5, price: 102.0, time: NaiveTime::from_hms_opt(9, 36, 5).unwrap() },
            Fill { side: Side::Sell, code: "TQQQ".into(), qty: 2, price: 105.0, time: NaiveTime::from_hms_opt(9, 36, 5).unwrap() },
        ]);
        assert!(l.fills(d(2026, 12, 8)).is_empty());
        l.apply("unknown", &snap(9, 900.0, true));
        assert_eq!(l.lots["TQQQ"].qty, 3, "장부에 없는 주문은 반영하지 않는다");
    }

    fn held(code: &str, qty: f64) -> Held {
        Held { code: code.into(), name: code.into(), qty, last: 110.0 }
    }

    #[test]
    fn owned_positions_exclude_other_holdings_and_shrink_to_account() {
        let mut l = Ledger::default();
        l.lots.insert("TQQQ".into(), Lot { qty: 10, avg_price: 100.0 });
        let (p, notes) = l.owned_on(&[held("TQQQ", 25.5), held("QLD", 4.0)], d(2026, 12, 8));
        assert_eq!(p, [Position { code: "TQQQ".into(), name: "TQQQ".into(), qty: 10, avg_price: 100.0, current_price: 110.0, eval_krw: 1100.0 }]);
        assert!(notes.is_empty(), "직접 산 보유분과 다른 종목은 엔진 보유가 아니다");

        let (p, notes) = l.owned_on(&[held("TQQQ", 6.0)], d(2026, 12, 8));
        assert_eq!(p[0].qty, 6);
        assert_eq!(l.lots["TQQQ"].qty, 6, "직접 팔아 계좌가 적으면 장부를 맞춘다");
        assert_eq!(notes.len(), 1);

        l.orders.push(OwnedOrder { done: true, filled: 6, amount: 600.0, ..order("b2", "TQQQ", Side::Buy) });
        let (p, notes) = l.owned_on(&[], d(2026, 12, 7));
        assert!(p.is_empty());
        assert_eq!((l.lots["TQQQ"].qty, notes.len()), (6, 0), "오늘 엔진 주문이 있으면 잔고 반영 지연일 수 있어 장부를 줄이지 않는다");
    }
}
