//! 한국투자증권 Open API 클라이언트. 엔드포인트·TR ID·필드는 KIS API 포털 문서 기준이다(task-10 보고서에 출처).
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::Mutex;

use crate::broker::{Balance, Broker, Fill, MinuteBars, Position, Rejected, Side};
use crate::clock::{is_weekend, now_kst};
use crate::config::TradingMode;
use crate::strategy::Bar;

pub(crate) const REAL_URL: &str = "https://openapi.koreainvestment.com:9443";
const PAPER_URL: &str = "https://openapivts.koreainvestment.com:29443";
/// 업종코드 2001 = 코스피200
const KOSPI200: &str = "2001";
/// 연속조회가 끝나지 않으면 실패로 본다(무한 루프 방지).
const MAX_PAGES: usize = 20;
const NO_LATENCY: u64 = u64::MAX;
/// 연속조회 키 (요청 FK, 요청 NK, 응답 fk, 응답 nk). 국내는 100, 해외는 200자리다.
pub(crate) type CtxKeys = [&'static str; 4];
const CTX100: CtxKeys = ["CTX_AREA_FK100", "CTX_AREA_NK100", "ctx_area_fk100", "ctx_area_nk100"];
pub const KEYRING_SERVICE: &str = "stock-daytrader";
pub const KEY_FIELDS: [&str; 3] = ["app_key", "app_secret", "account_no"];

/// `"paper/app_key"`처럼 모드별 키체인 키 이름.
pub fn key_name(mode: TradingMode, field: &str) -> String {
    let m = match mode {
        TradingMode::Paper => "paper",
        TradingMode::Live => "live",
    };
    format!("{m}/{field}")
}

/// 엔진별 키 묶음. 키체인 묶음 항목(`all`) 안에 키 `paper`/`live`로 JSON을 저장한다.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct KisCredentials {
    pub app_key: String,
    pub app_secret: String,
    pub account_no: String,
}

/// 묶음 항목의 키체인 계정 이름.
pub fn mode_account(mode: TradingMode) -> &'static str {
    match mode {
        TradingMode::Paper => "paper",
        TradingMode::Live => "live",
    }
}

/// 묶음이 없으면 `None`, 깨졌으면 오류(값은 오류에 넣지 않는다).
pub fn load_credentials(store: &dyn KeyStore, mode: TradingMode) -> anyhow::Result<Option<KisCredentials>> {
    store.get(mode_account(mode))?.map(|v| serde_json::from_str(&v).map_err(|_| anyhow!("키체인 KIS {} 키 형식 오류", mode_account(mode)))).transpose()
}

pub fn save_credentials(store: &dyn KeyStore, mode: TradingMode, c: &KisCredentials) -> anyhow::Result<()> {
    store.set(mode_account(mode), &serde_json::to_string(c)?)
}

/// 키체인 접근. 테스트가 실제 키체인을 건드리지 않게 분리했다.
pub trait KeyStore {
    fn get(&self, key: &str) -> anyhow::Result<Option<String>>;
    fn set(&self, key: &str, value: &str) -> anyhow::Result<()>;
    fn delete(&self, key: &str) -> anyhow::Result<()>;
}

/// 서비스 `stock-daytrader`의 macOS 키체인. 모든 키를 항목 하나에 모아 둔다([`Bundle`]).
pub struct Keychain;

static KEYCHAIN: Bundle<RawKeychain> = Bundle::new(RawKeychain);

impl KeyStore for Keychain {
    fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
        KEYCHAIN.get(key)
    }
    fn set(&self, key: &str, value: &str) -> anyhow::Result<()> {
        KEYCHAIN.set(key, value)
    }
    fn delete(&self, key: &str) -> anyhow::Result<()> {
        KEYCHAIN.delete(key)
    }
}

/// 키를 raw 저장소의 항목 하나(`all`)에 JSON 맵으로 모은다.
/// 재빌드마다 서명이 바뀌어 항목마다 뜨던 키체인 접근 허용 창을 실행당 한 번으로 줄인다.
pub struct Bundle<S> {
    raw: S,
    cache: std::sync::Mutex<Option<BTreeMap<String, String>>>,
}

const BUNDLE_ACCOUNT: &str = "all";

impl<S: KeyStore> Bundle<S> {
    pub const fn new(raw: S) -> Self {
        Self { raw, cache: std::sync::Mutex::new(None) }
    }

    /// 묶음은 처음 한 번만 읽는다. 잠금을 쥔 채 읽어 엔진이 동시에 불러도 확인 창은 한 번이다.
    fn with<T>(&self, f: impl FnOnce(&mut BTreeMap<String, String>) -> anyhow::Result<T>) -> anyhow::Result<T> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.is_none() {
            let saved = self.raw.get(BUNDLE_ACCOUNT)?;
            *cache = Some(saved.map(|v| serde_json::from_str(&v).map_err(|_| anyhow!("키체인 {KEYRING_SERVICE}/{BUNDLE_ACCOUNT} 형식 오류(이 항목을 지우고 설정에서 키를 다시 저장하세요)"))).transpose()?.unwrap_or_default());
        }
        f(cache.as_mut().expect("방금 채웠다"))
    }

    /// 저장에 성공했을 때만 메모리 값을 바꾼다.
    fn commit(&self, map: &mut BTreeMap<String, String>, next: BTreeMap<String, String>) -> anyhow::Result<()> {
        self.raw.set(BUNDLE_ACCOUNT, &serde_json::to_string(&next)?)?;
        *map = next;
        Ok(())
    }

    /// 예전 낱개 항목을 묶음에 넣고, 묶음을 다시 읽어 같을 때만 낱개를 지운다.
    fn adopt(&self, map: &mut BTreeMap<String, String>, key: &str, value: &str) -> anyhow::Result<()> {
        let mut next = map.clone();
        next.insert(key.into(), value.into());
        self.commit(map, next)?;
        let saved = self.raw.get(BUNDLE_ACCOUNT)?;
        anyhow::ensure!(saved.as_deref() == Some(serde_json::to_string(map)?.as_str()), "복사 확인 실패");
        self.raw.delete(key)
    }
}

impl<S: KeyStore> KeyStore for Bundle<S> {
    fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
        self.with(|m| {
            if let Some(v) = m.get(key) {
                return Ok(Some(v.clone()));
            }
            // 없는 항목은 확인 창 없이 None이 온다.
            let Some(v) = self.raw.get(key)? else { return Ok(None) };
            if let Err(e) = self.adopt(m, key, &v) {
                log::warn!("키체인 {key} 묶음 이전 실패(원본 유지): {e:#}");
            }
            Ok(Some(v))
        })
    }
    fn set(&self, key: &str, value: &str) -> anyhow::Result<()> {
        self.with(|m| {
            let mut next = m.clone();
            next.insert(key.into(), value.into());
            self.commit(m, next)
        })
    }
    fn delete(&self, key: &str) -> anyhow::Result<()> {
        self.with(|m| {
            // 낱개가 남아 있으면 같이 지운다. 안 지우면 다음 get이 되살린다.
            if let Err(e) = self.raw.delete(key) {
                if !m.contains_key(key) || !matches!(e.downcast_ref(), Some(keyring::Error::NoEntry)) {
                    return Err(e);
                }
            }
            let mut next = m.clone();
            if next.remove(key).is_some() {
                self.commit(m, next)?;
            }
            Ok(())
        })
    }
}

/// 항목 하나씩 읽고 쓰는 실제 키체인.
struct RawKeychain;

impl KeyStore for RawKeychain {
    fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
        match keyring::Entry::new(KEYRING_SERVICE, key)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn set(&self, key: &str, value: &str) -> anyhow::Result<()> {
        Ok(keyring::Entry::new(KEYRING_SERVICE, key)?.set_password(value)?)
    }
    fn delete(&self, key: &str) -> anyhow::Result<()> {
        Ok(keyring::Entry::new(KEYRING_SERVICE, key)?.delete_credential()?)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Token {
    pub mode: TradingMode,
    pub access_token: String,
    /// KST
    pub expires_at: NaiveDateTime,
}

pub struct KisClient {
    mode: TradingMode,
    app_key: String,
    app_secret: String,
    /// "XXXXXXXX-XX"
    account_no: String,
    http: reqwest::Client,
    token: Mutex<Option<Token>>,
    token_path: PathBuf,
    /// 엔진 폴더. 이벤트 로그(events.jsonl)를 여기에 쓴다.
    events_dir: PathBuf,
    min_interval: Duration,
    rate_limit_retries: u32,
    rate_limit_backoff: Duration,
    last_call: Mutex<Option<Instant>>,
    last_latency_ms: AtomicU64,
    /// 모의 클라이언트가 비교용 KOSPI200 분봉을 읽을 실전 키 클라이언트. 실전 엔진과 따로 두고 시세 조회에만 쓴다.
    index_source: Option<std::sync::Arc<KisClient>>,
}

impl KisClient {
    pub fn new(
        mode: TradingMode,
        app_key: String,
        app_secret: String,
        account_no: String,
        data_dir: &Path,
        min_interval: Duration,
        rate_limit_retries: u32,
        rate_limit_backoff: Duration,
    ) -> anyhow::Result<Self> {
        let ok = account_no.split_once('-').is_some_and(|(a, b)| {
            a.len() == 8 && b.len() == 2 && a.chars().chain(b.chars()).all(|c| c.is_ascii_digit())
        });
        if !ok {
            bail!("계좌번호 형식은 XXXXXXXX-XX 여야 한다");
        }
        Ok(Self {
            mode,
            app_key,
            app_secret,
            account_no,
            http: reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?,
            token: Mutex::new(None),
            token_path: data_dir.join("kis_token.json"),
            events_dir: data_dir.to_path_buf(),
            min_interval,
            rate_limit_retries,
            rate_limit_backoff,
            last_call: Mutex::new(None),
            last_latency_ms: AtomicU64::new(NO_LATENCY),
            index_source: None,
        })
    }

    pub fn with_index_source(self, index_source: Option<std::sync::Arc<KisClient>>) -> Self {
        Self { index_source, ..self }
    }

    /// 업종 분봉조회(실전 도메인 전용). 이 클라이언트의 키로 부르고 이벤트는 `events_dir`에 남긴다.
    pub(crate) async fn real_index_minute_bars(&self, events_dir: &Path) -> anyhow::Result<Vec<Bar>> {
        let today = now_kst().date_naive();
        let q = [
            ("FID_COND_MRKT_DIV_CODE", "U".to_string()),
            ("FID_ETC_CLS_CODE", "0".to_string()),
            ("FID_INPUT_ISCD", KOSPI200.to_string()),
            ("FID_INPUT_HOUR_1", "60".to_string()),
            ("FID_PW_DATA_INCU_YN", "N".to_string()),
        ];
        let path = "/uapi/domestic-stock/v1/quotations/inquire-time-indexchartprice";
        let (v, _) = self.get(events_dir, REAL_URL, path, "FHKUP03500200", &q, "").await?;
        parse_minute_bars(&v, today, INDEX_KEYS)
    }

    pub fn from_keyring(mode: TradingMode, data_dir: &Path, min_interval: Duration, rate_limit_retries: u32, rate_limit_backoff: Duration) -> anyhow::Result<Self> {
        let c = load_credentials(&Keychain, mode)?.with_context(|| format!("키체인 {KEYRING_SERVICE}/{} 없음", mode_account(mode)))?;
        Self::new(mode, c.app_key, c.app_secret, c.account_no, data_dir, min_interval, rate_limit_retries, rate_limit_backoff)
    }

    /// 엔진 시작 전 인증 확인. 캐시된 토큰이 유효하면 네트워크 호출 없이 통과한다.
    pub async fn check_connection(&self) -> anyhow::Result<()> {
        self.token().await.map(drop).context("KIS 인증 확인 실패")
    }

    pub(crate) fn base(&self) -> &'static str {
        match self.mode {
            TradingMode::Paper => PAPER_URL,
            TradingMode::Live => REAL_URL,
        }
    }

    pub(crate) fn tr(&self, live: &'static str, paper: &'static str) -> &'static str {
        match self.mode {
            TradingMode::Paper => paper,
            TradingMode::Live => live,
        }
    }


    pub(crate) fn account(&self) -> (String, String) {
        let (cano, prdt) = self.account_no.split_once('-').expect("validated in new");
        (cano.to_string(), prdt.to_string())
    }

    /// 요청 사이 최소 간격을 지킨다. 잠금을 쥔 채 기다려 호출이 줄을 선다.
    async fn throttle(&self) {
        let mut last = self.last_call.lock().await;
        if let Some(t) = *last {
            let wait = self.min_interval.saturating_sub(t.elapsed());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
        *last = Some(Instant::now());
    }

    fn record_api_latency(&self, start: Instant) {
        self.last_latency_ms.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
    }

    /// 토큰은 발급 빈도 제한이 있어 만료 10분 전까지 파일 캐시를 재사용한다.
    async fn token(&self) -> anyhow::Result<String> {
        let mut slot = self.token.lock().await;
        if slot.is_none() {
            *slot = crate::storage::read_json::<Token>(&self.token_path).unwrap_or_else(|e| {
                log::warn!("token cache unreadable, reissuing: {e:#}");
                None
            });
        }
        let fresh_until = now_kst().naive_local() + chrono::Duration::minutes(10);
        if let Some(t) = slot.as_ref().filter(|t| t.mode == self.mode && t.expires_at > fresh_until) {
            return Ok(t.access_token.clone());
        }
        self.throttle().await;
        let start = Instant::now();
        let res = self
            .http
            .post(format!("{}/oauth2/tokenP", self.base()))
            .json(&json!({ "grant_type": "client_credentials", "appkey": self.app_key, "appsecret": self.app_secret }))
            .send()
            .await?;
        let status = res.status();
        let body: Value = serde_json::from_str(&res.text().await?).with_context(|| format!("token HTTP {status}"))?;
        let t = parse_token(&body, self.mode).with_context(|| format!("token HTTP {status}"))?;
        if status.is_success() {
            self.record_api_latency(start);
        }
        write_secret_json(&self.token_path, &t)?;
        log::info!("KIS token issued, expires {}", t.expires_at);
        *slot = Some(t.clone());
        Ok(t.access_token)
    }

    async fn headers(&self, tr_id: &str, tr_cont: &str) -> anyhow::Result<reqwest::header::HeaderMap> {
        let token = self.token().await?;
        let mut h = reqwest::header::HeaderMap::new();
        for (k, v) in [
            ("content-type", "application/json; charset=utf-8".to_string()),
            ("authorization", format!("Bearer {token}")),
            ("appkey", self.app_key.clone()),
            ("appsecret", self.app_secret.clone()),
            ("tr_id", tr_id.to_string()),
            ("tr_cont", tr_cont.to_string()),
            ("custtype", "P".to_string()),
        ] {
            h.insert(k, v.parse()?);
        }
        Ok(h)
    }

    fn note_rate_limited(&self, events_dir: &Path, tr_id: &str, attempt: u32) {
        let msg = format!("{tr_id} 초당 호출 한도 초과, {}ms 후 재시도 ({}/{})", self.rate_limit_backoff.as_millis(), attempt + 1, self.rate_limit_retries);
        log::warn!("{msg}");
        crate::runtime::record_event(events_dir, crate::events::Level::Warn, "Broker API", &msg, None);
    }

    /// 조회. 한도 초과 재시도 이벤트는 호출한 엔진 폴더(`events_dir`)에 남긴다(클라이언트를 국장·미장이 같이 쓴다).
    pub(crate) async fn get(&self, events_dir: &Path, base: &str, path: &str, tr_id: &str, query: &[(&str, String)], tr_cont: &str) -> anyhow::Result<(Value, String)> {
        let headers = self.headers(tr_id, tr_cont).await?;
        for attempt in 0.. {
            self.throttle().await;
            let start = Instant::now();
            let res = self.http.get(format!("{base}{path}")).headers(headers.clone()).query(query).send().await
                .map_err(reqwest::Error::without_url).with_context(|| format!("KIS {tr_id} {path}"))?;
            let status = res.status();
            let next = res.headers().get("tr_cont").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            let text = res.text().await.map_err(reqwest::Error::without_url)
                .with_context(|| format!("KIS {tr_id} {path}"))?;
            if attempt < self.rate_limit_retries && is_rate_limited(&text) {
                self.note_rate_limited(events_dir, tr_id, attempt);
                tokio::time::sleep(self.rate_limit_backoff).await;
                continue;
            }
            let body = parse_response(status, &text, tr_id)?;
            self.record_api_latency(start);
            return Ok((body, next));
        }
        unreachable!()
    }

    pub(crate) async fn post(&self, path: &str, tr_id: &str, body: Value) -> anyhow::Result<Value> {
        let headers = self.headers(tr_id, "").await?;
        self.throttle().await;
        let start = Instant::now();
        let res = self.http.post(format!("{}{path}", self.base())).headers(headers).json(&body).send().await?;
        let status = res.status();
        let body = parse_response(status, &res.text().await?, tr_id)?;
        self.record_api_latency(start);
        Ok(body)
    }

    /// 연속조회(tr_cont M/F → 다음 요청 N, CTX_AREA_*100 전달)를 끝까지 따라간다.
    pub(crate) async fn get_pages(&self, events_dir: &Path, path: &str, tr_id: &str, query: Vec<(&str, String)>, ctx: CtxKeys) -> anyhow::Result<Vec<Value>> {
        let (mut fk, mut nk, mut cont) = (String::new(), String::new(), String::new());
        let mut pages = Vec::new();
        for _ in 0..MAX_PAGES {
            let mut q = query.clone();
            q.push((ctx[0], fk.clone()));
            q.push((ctx[1], nk.clone()));
            let (v, next) = self.get(events_dir, self.base(), path, tr_id, &q, &cont).await?;
            fk = v[ctx[2]].as_str().unwrap_or("").to_string();
            nk = v[ctx[3]].as_str().unwrap_or("").to_string();
            pages.push(v);
            if !matches!(next.as_str(), "M" | "F") {
                return Ok(pages);
            }
            cont = "N".into();
        }
        bail!("{tr_id}: 연속조회가 {MAX_PAGES}쪽을 넘었다")
    }

    async fn balance_pages(&self) -> anyhow::Result<Vec<Value>> {
        let (cano, prdt) = self.account();
        let s = |v: &str| v.to_string();
        self.get_pages(
            &self.events_dir,
            "/uapi/domestic-stock/v1/trading/inquire-balance",
            self.tr("TTTC8434R", "VTTC8434R"),
            vec![
                ("CANO", cano),
                ("ACNT_PRDT_CD", prdt),
                ("AFHR_FLPR_YN", s("N")),
                ("OFL_YN", s("")),
                ("INQR_DVSN", s("01")),
                ("UNPR_DVSN", s("01")),
                ("FUND_STTL_ICLD_YN", s("N")),
                ("FNCG_AMT_AUTO_RDPT_YN", s("N")),
                ("PRCS_DVSN", s("01")),
            ],
            CTX100,
        )
        .await
    }

    /// `price`가 있으면 지정가(00), 없으면 시장가(01)
    async fn order(&self, side: Side, code: &str, qty: u64, price: Option<u64>) -> anyhow::Result<String> {
        let (cano, prdt) = self.account();
        let (tr, sll_type) = match side {
            Side::Sell => (self.tr("TTTC0011U", "VTTC0011U"), "01"),
            Side::Buy => (self.tr("TTTC0012U", "VTTC0012U"), ""),
        };
        let body = json!({
            "CANO": cano, "ACNT_PRDT_CD": prdt, "PDNO": code,
            "ORD_DVSN": if price.is_some() { "00" } else { "01" }, "ORD_QTY": qty.to_string(), "ORD_UNPR": price.unwrap_or(0).to_string(),
            "EXCG_ID_DVSN_CD": "KRX", "SLL_TYPE": sll_type,
        });
        let id = parse_order(&self.post("/uapi/domestic-stock/v1/trading/order-cash", tr, body).await?)?;
        log::info!("order {side:?} {code} x{qty} accepted: {id}");
        Ok(id)
    }
}

impl Broker for KisClient {
    async fn kr_cash_qty(&self, code: &str, price: Option<u64>, fee_rate: f64) -> anyhow::Result<Option<u64>> {
        let (cano, product) = self.account();
        // KIS는 미수 없는 전량 매수 가능 금액·수량을 시장가 구분으로 조회하도록 한다.
        let query = [
            ("CANO", cano), ("ACNT_PRDT_CD", product), ("PDNO", code.to_owned()),
            ("ORD_UNPR", price.unwrap_or(0).to_string()), ("ORD_DVSN", "01".into()),
            ("CMA_EVLU_AMT_ICLD_YN", "N".into()), ("OVRS_ICLD_YN", "N".into()),
        ];
        let (v, _) = self.get(&self.events_dir, self.base(),
            "/uapi/domestic-stock/v1/trading/inquire-psbl-order",
            self.tr("TTTC8908R", "VTTC8908R"), &query, "").await?;
        Ok(Some(parse_cash_qty(&v["output"], price, fee_rate)?))
    }

    /// 국내주식기간별시세(일봉). `FID_ORG_ADJ_PRC=0`이 수정주가다(12/17 실전 조회로 분배락 전 가격이 낮게 나옴을 확인).
    async fn daily_bars(&self, code: &str, end: NaiveDate, days: usize) -> anyhow::Result<Vec<crate::overnight::DailyBar>> {
        // 한 번에 최대 100행. 휴장일을 감안해 달력 일수를 넉넉히 잡는다.
        let start = end - chrono::Days::new(days as u64 * 2 + 10);
        let q = [
            ("FID_COND_MRKT_DIV_CODE", "J".to_string()),
            ("FID_INPUT_ISCD", code.to_string()),
            ("FID_INPUT_DATE_1", start.format("%Y%m%d").to_string()),
            ("FID_INPUT_DATE_2", end.format("%Y%m%d").to_string()),
            ("FID_PERIOD_DIV_CODE", "D".to_string()),
            ("FID_ORG_ADJ_PRC", "0".to_string()),
        ];
        let path = "/uapi/domestic-stock/v1/quotations/inquire-daily-itemchartprice";
        let (v, _) = self.get(&self.events_dir, self.base(), path, "FHKST03010100", &q, "").await?;
        let rows = parse_daily(&v)?;
        Ok(rows[rows.len().saturating_sub(days)..].to_vec())
    }

    async fn is_trading_day(&self, date: NaiveDate) -> anyhow::Result<bool> {
        if self.mode == TradingMode::Paper {
            // 국내휴장일조회는 모의투자 미지원이고 실전 키가 따로 필요하다.
            log::warn!("paper mode: holiday API unsupported, checking weekends only for {date}");
            return Ok(!is_weekend(date));
        }
        let ymd = date.format("%Y%m%d").to_string();
        let q = [("BASS_DT", ymd), ("CTX_AREA_NK", String::new()), ("CTX_AREA_FK", String::new())];
        let (v, _) = self.get(&self.events_dir, REAL_URL, "/uapi/domestic-stock/v1/quotations/chk-holiday", "CTCA0903R", &q, "").await?;
        parse_holiday(&v, date)
    }

    async fn minute_bars(&self, code: &str) -> anyhow::Result<MinuteBars> {
        self.minute_bars_at(code, now_kst().time()).await
    }

    /// 주식당일분봉조회는 `FID_INPUT_HOUR_1`(HHMMSS) 시각까지 최대 30건을 준다(실전·모의 같은 TR).
    async fn minute_bars_at(&self, code: &str, end: NaiveTime) -> anyhow::Result<MinuteBars> {
        let now = now_kst();
        let q = [
            ("FID_COND_MRKT_DIV_CODE", "J".to_string()),
            ("FID_INPUT_ISCD", code.to_string()),
            ("FID_INPUT_HOUR_1", end.format("%H%M%S").to_string()),
            ("FID_PW_DATA_INCU_YN", "Y".to_string()),
            ("FID_ETC_CLS_CODE", String::new()),
        ];
        let path = "/uapi/domestic-stock/v1/quotations/inquire-time-itemchartprice";
        let (v, _) = self.get(&self.events_dir, self.base(), path, "FHKST03010200", &q, "").await?;
        Ok(MinuteBars { name: parse_item_name(&v), bars: parse_minute_bars(&v, now.date_naive(), STOCK_KEYS)? })
    }

    async fn index_minute_bars(&self) -> anyhow::Result<Vec<Bar>> {
        if self.mode == TradingMode::Paper {
            // 업종 분봉조회는 모의투자 미지원. 모의에서 되는 업종 일봉의 오늘 행을 "하루치 봉 하나"로 쓴다.
            let today = now_kst().date_naive();
            let ymd = today.format("%Y%m%d").to_string();
            let q = [
                ("FID_COND_MRKT_DIV_CODE", "U".to_string()),
                ("FID_INPUT_ISCD", KOSPI200.to_string()),
                ("FID_INPUT_DATE_1", ymd.clone()),
                ("FID_INPUT_DATE_2", ymd),
                ("FID_PERIOD_DIV_CODE", "D".to_string()),
            ];
            let path = "/uapi/domestic-stock/v1/quotations/inquire-daily-indexchartprice";
            let (v, _) = self.get(&self.events_dir, PAPER_URL, path, "FHKUP03500100", &q, "").await?;
            return Ok(vec![parse_index_daily(&v, today)?]);
        }
        self.real_index_minute_bars(&self.events_dir).await
    }

    async fn comparison_index_bars(&self) -> Option<anyhow::Result<Vec<Bar>>> {
        if self.mode == TradingMode::Live {
            return None;
        }
        // 실전 키가 없으면 모을 분봉이 없다(엔진 시작 때 경고를 남긴다).
        Some(match &self.index_source {
            Some(live) => live.real_index_minute_bars(&self.events_dir).await,
            None => Ok(Vec::new()),
        })
    }

    async fn market_buy(&self, code: &str, qty: u64) -> anyhow::Result<String> {
        self.order(Side::Buy, code, qty, None).await
    }

    async fn limit_buy(&self, code: &str, qty: u64, price: u64) -> anyhow::Result<String> {
        self.order(Side::Buy, code, qty, Some(price)).await
    }

    async fn market_sell(&self, code: &str, qty: u64) -> anyhow::Result<String> {
        self.order(Side::Sell, code, qty, None).await
    }

    async fn cancel_order(&self, order_id: &str) -> anyhow::Result<()> {
        let (orgno, odno) = order_id.split_once(':').ok_or_else(|| anyhow!("bad order id {order_id}"))?;
        let (cano, prdt) = self.account();
        let body = json!({
            "CANO": cano, "ACNT_PRDT_CD": prdt, "KRX_FWDG_ORD_ORGNO": orgno, "ORGN_ODNO": odno,
            "ORD_DVSN": "01", "RVSE_CNCL_DVSN_CD": "02", "ORD_QTY": "0", "ORD_UNPR": "0",
            "QTY_ALL_ORD_YN": "Y", "EXCG_ID_DVSN_CD": "KRX",
        });
        self.post("/uapi/domestic-stock/v1/trading/order-rvsecncl", self.tr("TTTC0013U", "VTTC0013U"), body).await?;
        log::info!("cancel requested for {order_id}");
        Ok(())
    }

    async fn balance(&self) -> anyhow::Result<Balance> {
        parse_balance(&self.balance_pages().await?)
    }

    fn api_latency_ms(&self) -> Option<u64> {
        let ms = self.last_latency_ms.load(Ordering::Relaxed);
        (ms != NO_LATENCY).then_some(ms)
    }

    async fn today_fills(&self) -> anyhow::Result<Vec<Fill>> {
        let (cano, prdt) = self.account();
        let ymd = now_kst().format("%Y%m%d").to_string();
        let s = |v: &str| v.to_string();
        let pages = self
            .get_pages(
                &self.events_dir,
                "/uapi/domestic-stock/v1/trading/inquire-daily-ccld",
                self.tr("TTTC0081R", "VTTC0081R"),
                vec![
                    ("CANO", cano),
                    ("ACNT_PRDT_CD", prdt),
                    ("INQR_STRT_DT", ymd.clone()),
                    ("INQR_END_DT", ymd),
                    ("SLL_BUY_DVSN_CD", s("00")),
                    ("PDNO", s("")),
                    ("CCLD_DVSN", s("01")),
                    ("ORD_GNO_BRNO", s("")),
                    ("ODNO", s("")),
                    ("INQR_DVSN", s("01")),
                    ("INQR_DVSN_1", s("")),
                    ("INQR_DVSN_3", s("00")),
                    ("EXCG_ID_DVSN_CD", s("KRX")),
                ],
                CTX100,
            )
            .await?;
        let mut out = Vec::new();
        for p in &pages {
            out.extend(parse_fills(p)?);
        }
        Ok(out)
    }
}

/// 초당 호출 한도 초과 코드. 둘 다 실측 HTTP 500으로 왔다.
const RATE_LIMIT_CODES: [&str; 2] = ["EGW00215", "EGW00201"];

/// 본문의 `msg_cd`가 초당 호출 한도 초과인지. HTTP 상태와 무관하게 본다.
fn rate_limit_code(text: &str) -> Option<String> {
    let v = serde_json::from_str::<Value>(text).ok()?;
    let code = v["msg_cd"].as_str()?.trim();
    RATE_LIMIT_CODES.contains(&code).then(|| code.to_string())
}

fn is_rate_limited(text: &str) -> bool {
    rate_limit_code(text).is_some()
}

fn parse_response(status: reqwest::StatusCode, text: &str, tr_id: &str) -> anyhow::Result<Value> {
    let v: Value = serde_json::from_str(text)
        .with_context(|| format!("{tr_id} HTTP {status}: {}", text.chars().take(200).collect::<String>()))?;
    // 한도 초과는 게이트웨이가 받지 않은 요청이라 non-2xx여도 확정 거부다. 재시도는 호출부(GET)만 한다.
    if let Some(code) = rate_limit_code(text) {
        let msg = format!("KIS {code} {}", v["msg1"].as_str().unwrap_or("(no msg1)").trim());
        return Err(anyhow::Error::from(Rejected(msg))).with_context(|| format!("{tr_id} HTTP {status}"));
    }
    // 2xx가 아니면 본문이 있어도 결과를 모르는 것으로 본다. 2xx에서 rt_cd가 실패여야 확실한 거부다.
    if !status.is_success() {
        bail!("{tr_id} HTTP {status}: {}", text.chars().take(200).collect::<String>());
    }
    check(&v).with_context(|| format!("{tr_id} HTTP {status}"))?;
    Ok(v)
}

/// 토큰 파일은 비밀이므로 0600으로 만든다.
pub(crate) fn write_secret_json<T: Serialize>(path: &Path, v: &T) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp); // mode는 새로 만들 때만 적용된다
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    f.write_all(&serde_json::to_vec_pretty(v)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub(crate) fn str_field<'a>(v: &'a Value, k: &str) -> anyhow::Result<&'a str> {
    v[k].as_str().map(str::trim).ok_or_else(|| anyhow!("missing field {k}"))
}

/// 국내주식기간별시세 `output2`(최신일 먼저)를 날짜 오름차순 일봉으로 바꾼다.
pub(crate) fn parse_daily(v: &Value) -> anyhow::Result<Vec<crate::overnight::DailyBar>> {
    let rows = v["output2"].as_array().ok_or_else(|| anyhow!("output2 없음"))?;
    let mut bars = rows.iter()
        .filter(|r| r["stck_bsop_date"].as_str().is_some_and(|d| !d.trim().is_empty()))
        .map(|r| {
            let date = NaiveDate::parse_from_str(str_field(r, "stck_bsop_date")?, "%Y%m%d")?;
            Ok(crate::overnight::DailyBar { date, open: num(r, "stck_oprc")?, close: num(r, "stck_clpr")? })
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    bars.sort_by_key(|b| b.date);
    Ok(bars)
}

pub(crate) fn num(v: &Value, k: &str) -> anyhow::Result<f64> {
    let s = str_field(v, k)?;
    s.parse::<f64>().with_context(|| format!("{k}={s:?}"))
}

fn qty(v: &Value, k: &str) -> anyhow::Result<u64> {
    let s = str_field(v, k)?;
    s.parse::<u64>().with_context(|| format!("{k}={s:?}"))
}

/// 조회 수량(`nrcvb_buy_qty`)은 상한가 기준이라, 지정가 주문은 미수 없는 금액을 지정가와 수수료로 나눈다.
fn parse_cash_qty(o: &Value, price: Option<u64>, fee_rate: f64) -> anyhow::Result<u64> {
    match price {
        Some(p) => Ok((num(o, "nrcvb_buy_amt")? / (p as f64 * (1.0 + fee_rate))).floor() as u64),
        None => qty(o, "nrcvb_buy_qty"),
    }
}

pub(crate) fn hms(v: &Value, k: &str) -> anyhow::Result<NaiveTime> {
    let s = str_field(v, k)?;
    NaiveTime::parse_from_str(s, "%H%M%S").with_context(|| format!("{k}={s:?}"))
}

pub(crate) fn rows<'a>(v: &'a Value, k: &str) -> anyhow::Result<&'a Vec<Value>> {
    v[k].as_array().ok_or_else(|| anyhow!("missing array {k}"))
}

/// `rt_cd`가 "0"이 아니면 실패다.
pub(crate) fn check(v: &Value) -> anyhow::Result<()> {
    match v["rt_cd"].as_str() {
        Some("0") => Ok(()),
        _ => Err(Rejected(format!(
            "KIS {} {}",
            v["msg_cd"].as_str().unwrap_or("?").trim(),
            v["msg1"].as_str().unwrap_or("(no msg1)").trim()
        ))
        .into()),
    }
}

pub(crate) fn parse_token(v: &Value, mode: TradingMode) -> anyhow::Result<Token> {
    let access_token = v["access_token"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("token issue failed: {v}"))?;
    let exp = str_field(v, "access_token_token_expired")?;
    Ok(Token {
        mode,
        access_token: access_token.to_string(),
        expires_at: NaiveDateTime::parse_from_str(exp, "%Y-%m-%d %H:%M:%S").with_context(|| format!("expiry {exp:?}"))?,
    })
}

/// 대출일별 잔고 행은 종목별로 합산하고 계좌 합계는 첫 페이지에서 읽는다.
fn parse_balance(pages: &[Value]) -> anyhow::Result<Balance> {
    let first = pages.first().ok_or_else(|| anyhow!("empty balance"))?;
    let mut positions: Vec<Position> = Vec::new();
    for page in pages {
        check(page)?;
        for row in rows(page, "output1")? {
            let qty = qty(row, "hldg_qty")?;
            if qty == 0 {
                continue;
            }
            let code = str_field(row, "pdno")?;
            let avg_price = num(row, "pchs_avg_pric")?;
            let eval_krw = num(row, "evlu_amt")?;
            if let Some(position) = positions.iter_mut().find(|p| p.code == code) {
                let cost = position.avg_price * position.qty.shares() + avg_price * qty as f64;
                position.qty += qty.into();
                position.avg_price = cost / position.qty.shares();
                position.eval_krw += eval_krw;
            } else {
                positions.push(Position {
                    code: code.to_string(),
                    name: str_field(row, "prdt_name")?.to_string(),
                    qty: qty.into(),
                    avg_price,
                    current_price: num(row, "prpr")?,
                    eval_krw,
                });
            }
        }
    }
    let summary = rows(first, "output2")?.first().ok_or_else(|| anyhow!("empty output2"))?;
    Ok(Balance {
        positions,
        cash_krw: num(summary, "dnca_tot_amt")?,
        total_eval_krw: num(summary, "tot_evlu_amt")?,
        fx_krw: None,
        engine_only: false,
    })
}

pub(crate) fn parse_order(v: &Value) -> anyhow::Result<String> {
    check(v)?;
    let o = &v["output"];
    Ok(format!("{}:{}", str_field(o, "KRX_FWDG_ORD_ORGNO")?, str_field(o, "ODNO")?))
}

pub(crate) fn parse_holiday(v: &Value, date: NaiveDate) -> anyhow::Result<bool> {
    check(v)?;
    let ymd = date.format("%Y%m%d").to_string();
    let row = rows(v, "output")?.iter().find(|r| r["bass_dt"].as_str() == Some(ymd.as_str()));
    Ok(str_field(row.ok_or_else(|| anyhow!("holiday row for {date} missing"))?, "opnd_yn")? == "Y")
}

/// (시가, 고가, 저가, 현재가) 필드 이름
type BarKeys = [&'static str; 4];
const STOCK_KEYS: BarKeys = ["stck_oprc", "stck_hgpr", "stck_lwpr", "stck_prpr"];
const INDEX_KEYS: BarKeys = ["bstp_nmix_oprc", "bstp_nmix_hgpr", "bstp_nmix_lwpr", "bstp_nmix_prpr"];

/// 응답은 최신순이다. 오늘 행만 시각 오름차순으로 돌려준다.
pub(crate) fn parse_minute_bars(v: &Value, date: NaiveDate, keys: BarKeys) -> anyhow::Result<Vec<Bar>> {
    check(v)?;
    let ymd = date.format("%Y%m%d").to_string();
    let mut bars = BTreeMap::new();
    for r in rows(v, "output2")?.iter().filter(|r| r["stck_bsop_date"].as_str() == Some(ymd.as_str())) {
        let time = hms(r, "stck_cntg_hour")?;
        let [o, h, l, c] = keys;
        let bar = Bar { time, open: num(r, o)?, high: num(r, h)?, low: num(r, l)?, close: num(r, c)?, volume: qty(r, "cntg_vol")? };
        bars.insert(time, bar);
    }
    Ok(bars.into_values().collect())
}

/// 종목 분봉 응답 output1의 종목명. 없으면 빈 값.
pub(crate) fn parse_item_name(v: &Value) -> String {
    v["output1"]["hts_kor_isnm"].as_str().unwrap_or_default().trim().to_string()
}

/// 업종 일봉의 오늘 행을 09:00 봉 하나로 만든다(시가 = 오늘 시가, 종가 = 현재 지수).
pub(crate) fn parse_index_daily(v: &Value, date: NaiveDate) -> anyhow::Result<Bar> {
    check(v)?;
    let ymd = date.format("%Y%m%d").to_string();
    let r = rows(v, "output2")?
        .iter()
        .find(|r| r["stck_bsop_date"].as_str() == Some(ymd.as_str()))
        .ok_or_else(|| anyhow!("no index daily row for {date}"))?;
    let [o, h, l, c] = INDEX_KEYS;
    Ok(Bar {
        time: crate::config::Market::Kr.open(),
        open: num(r, o)?,
        high: num(r, h)?,
        low: num(r, l)?,
        close: num(r, c)?,
        volume: qty(r, "acml_vol")?,
    })
}

/// 주문별 누적 체결(총체결수량·총체결금액). 시각은 주문시각이다.
pub(crate) fn parse_fills(v: &Value) -> anyhow::Result<Vec<Fill>> {
    check(v)?;
    let mut out = Vec::new();
    for r in rows(v, "output1")? {
        let q = qty(r, "tot_ccld_qty")?;
        if q == 0 {
            continue;
        }
        let side = match str_field(r, "sll_buy_dvsn_cd")? {
            "01" => Side::Sell,
            "02" => Side::Buy,
            other => bail!("unknown sll_buy_dvsn_cd {other}"),
        };
        out.push(Fill {
            side,
            code: str_field(r, "pdno")?.to_string(),
            qty: q.into(),
            price: num(r, "tot_ccld_amt")? / q as f64,
            time: hms(r, "ord_tmd")?,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cash_qty_uses_limit_price_for_limit_orders() {
        // 2026-12-18: 시장가 조회 수량은 상한가(1,667원) 기준 367주, 실제 지정가는 1,288원
        let o = json!({"nrcvb_buy_amt": "613000", "nrcvb_buy_qty": "367"});
        assert_eq!(parse_cash_qty(&o, Some(1_288), 0.00015).unwrap(), 475);
        assert_eq!(parse_cash_qty(&o, None, 0.00015).unwrap(), 367, "시장가 주문은 증권사 수량을 그대로 쓴다");
        // 10주 값에 딱 맞는 현금은 수수료 때문에 9주까지만 산다
        assert_eq!(parse_cash_qty(&json!({"nrcvb_buy_amt": "12880"}), Some(1_288), 0.00015).unwrap(), 9);
        assert!(parse_cash_qty(&json!({"nrcvb_buy_qty": "367"}), Some(1_288), 0.00015).is_err(), "금액이 없으면 매수하지 않는다");
    }

    #[test]
    fn parse_daily_sorts_ascending() {
        let v = serde_json::json!({"output2": [
            {"stck_bsop_date": "20261217", "stck_oprc": "80825", "stck_clpr": "80220"},
            {"stck_bsop_date": "20261216", "stck_oprc": "75980", "stck_clpr": "78300"},
        ]});
        let d = |day| NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        assert_eq!(parse_daily(&v).unwrap(), vec![
            crate::overnight::DailyBar { date: d(16), open: 75980.0, close: 78300.0 },
            crate::overnight::DailyBar { date: d(17), open: 80825.0, close: 80220.0 },
        ]);
    }

    #[test]
    fn parse_daily_rejects_bad_price() {
        let v = serde_json::json!({"output2": [{"stck_bsop_date": "20261217", "stck_oprc": "", "stck_clpr": "80220"}]});
        assert!(parse_daily(&v).is_err());
    }

    /// 값이 있는 항목을 읽은 횟수를 센다(키체인 접근 허용 창이 뜨는 경우).
    #[derive(Default)]
    struct CountStore {
        map: std::cell::RefCell<BTreeMap<String, String>>,
        hits: std::cell::Cell<usize>,
    }

    impl KeyStore for CountStore {
        fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
            let v = self.map.borrow().get(key).cloned();
            self.hits.set(self.hits.get() + v.is_some() as usize);
            Ok(v)
        }
        fn set(&self, key: &str, value: &str) -> anyhow::Result<()> {
            self.map.borrow_mut().insert(key.into(), value.into());
            Ok(())
        }
        fn delete(&self, key: &str) -> anyhow::Result<()> {
            self.map.borrow_mut().remove(key);
            Ok(())
        }
    }

    #[test]
    fn bundle_reads_one_item_per_run_after_moving_legacy_items() {
        let raw = CountStore::default();
        raw.set("live", "L").unwrap();
        raw.set("toss", "T").unwrap();
        let first = Bundle::new(raw);
        assert_eq!(first.get("live").unwrap().as_deref(), Some("L"));
        assert_eq!(first.get("toss").unwrap().as_deref(), Some("T"));

        let next = Bundle::new(first.raw);
        next.raw.hits.set(0);
        assert_eq!(next.get("live").unwrap().as_deref(), Some("L"));
        assert_eq!(next.get("toss").unwrap().as_deref(), Some("T"));
        assert_eq!(next.get("slack_webhook").unwrap(), None);
        assert_eq!(next.raw.hits.get(), 1, "다음 실행은 묶음 항목 하나만 읽는다");
    }

    #[test]
    fn bundle_rejects_broken_item_without_leaking_value() {
        let raw = CountStore::default();
        raw.set("all", "secret-not-json").unwrap();
        let err = Bundle::new(raw).get("live").unwrap_err();
        assert!(!format!("{err:#}").contains("secret"), "{err:#}");
    }

    fn fixture(name: &str) -> Value {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kis").join(name);
        serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
    }

    #[test]
    fn kis_parses_balance_fixture() {
        let balance = parse_balance(&[fixture("balance.json")]).unwrap();
        assert_eq!(balance.positions.len(), 1);
        let position = &balance.positions[0];
        assert_eq!((position.code.as_str(), position.qty, position.avg_price), ("122630", 100.into(), 10_050.0));
        assert_eq!(balance.total_eval_krw, 1_356_455.0);

        let err = parse_balance(&[fixture("error.json")]).unwrap_err();
        assert!(format!("{err:#}").contains("원장에서 허용 가능한 초당 거래건수를 초과하였습니다."), "{err:#}");
        assert!(err.downcast_ref::<Rejected>().is_some(), "rt_cd 실패는 확실한 거부다");
    }

    #[test]
    fn parse_balance_reads_name_price_eval() {
        let balance = parse_balance(&[fixture("balance.json")]).unwrap();
        let position = &balance.positions[0];
        assert_eq!(position.name, "KODEX 레버리지");
        assert_eq!(position.current_price, 10_100.0);
        assert_eq!(position.eval_krw, 1_010_000.0);
        assert_eq!(balance.cash_krw, 400_000.0);
    }

    #[test]
    fn kis_parses_quote_order_and_fill_fixtures() {
        let d = |s| NaiveDate::parse_from_str(s, "%Y%m%d").unwrap();
        let t = |s| NaiveTime::parse_from_str(s, "%H%M%S").unwrap();

        let bars = parse_minute_bars(&fixture("minute_bars.json"), d("20220902"), STOCK_KEYS).unwrap();
        assert_eq!(bars.iter().map(|b| b.time).collect::<Vec<_>>(), [t("095900"), t("100000")], "전일 행 제외, 오름차순");
        assert_eq!((bars[1].open, bars[1].close, bars[1].volume), (92_400.0, 92_500.0, 1383));
        assert_eq!(parse_item_name(&fixture("minute_bars.json")), "SK하이닉스");
        let idx = parse_minute_bars(&fixture("index_minute_bars.json"), d("20240129"), INDEX_KEYS).unwrap();
        assert_eq!(idx.last().unwrap().close, 833.56);
        let day = parse_index_daily(&fixture("index_daily.json"), d("20220509")).unwrap();
        assert_eq!((day.open, day.close), (2634.32, 2610.81));
        assert!(parse_index_daily(&fixture("index_daily.json"), d("20220510")).is_err(), "오늘 행이 없으면 실패");

        assert!(!parse_holiday(&fixture("holiday.json"), d("20221230")).unwrap());
        assert!(parse_holiday(&fixture("holiday.json"), d("20230102")).unwrap());
        assert!(parse_holiday(&fixture("holiday.json"), d("20230103")).is_err());

        assert_eq!(parse_order(&fixture("order.json")).unwrap(), "06010:0001569157");
        let fills = parse_fills(&fixture("daily_ccld.json")).unwrap();
        assert_eq!(fills[0], Fill { side: Side::Sell, code: "122630".into(), qty: 60.into(), price: 10_100.0, time: t("151500") });
        assert_eq!(fills[1].side, Side::Buy);

        let tok = parse_token(&fixture("token.json"), TradingMode::Paper).unwrap();
        assert_eq!(tok.expires_at.to_string(), "2023-12-22 08:16:59");
    }

    const RATE_LIMIT_BODY: &str = r#"{"rt_cd":"1","msg_cd":"EGW00215","msg1":"원장에서 허용 가능한 초당 거래건수를 초과하였습니다."}"#;

    #[test]
    fn rate_limit_body_is_rejected_for_orders() {
        let s500 = reqwest::StatusCode::INTERNAL_SERVER_ERROR;
        let err = parse_response(s500, RATE_LIMIT_BODY, "TTTC0012U").unwrap_err();
        assert!(err.downcast_ref::<Rejected>().is_some(), "{err:#}");
        let odd = r#"{"rt_cd":"0","msg_cd":"EGW00215","msg1":"x"}"#;
        let err = parse_response(reqwest::StatusCode::OK, odd, "TTTC0012U").unwrap_err();
        assert!(err.downcast_ref::<Rejected>().is_some(), "rt_cd 0이어도 패닉 없이 거부: {err:#}");
        let other = r#"{"rt_cd":"1","msg_cd":"EGW00123","msg1":"x"}"#;
        let err = parse_response(s500, other, "TTTC0012U").unwrap_err();
        assert!(err.downcast_ref::<Rejected>().is_none(), "그 외 non-2xx는 결과 모름: {err:#}");
    }

    #[test]
    fn rate_limit_get_retries_then_errs() {
        assert!(is_rate_limited(RATE_LIMIT_BODY));
        // 2026-12-04 모의 잔고 조회에서 실측한 다른 한도 초과 코드
        assert!(is_rate_limited(r#"{"rt_cd":"1","msg_cd":"EGW00201","msg1":"초당 거래건수를 초과하였습니다."}"#));
        assert!(!is_rate_limited(r#"{"rt_cd":"1","msg_cd":"EGW00123"}"#));
        assert!(!is_rate_limited("not json"));
    }

    #[test]
    fn rate_limit_retry_is_recorded_as_warn_event() {
        let dir = tempfile::tempdir().unwrap();
        let c = KisClient::new(TradingMode::Paper, "k".into(), "s".into(), "12345678-01".into(), dir.path(), Duration::ZERO, 3, Duration::from_millis(1500)).unwrap();
        c.note_rate_limited(dir.path(), "VTTC8434R", 0);
        let log = std::fs::read_to_string(dir.path().join("events.jsonl")).unwrap_or_default();
        assert!(log.contains(r#""level":"WARN""#) && log.contains("VTTC8434R 초당 호출 한도 초과, 1500ms 후 재시도 (1/3)"), "{log}");
    }

    #[test]
    fn token_file_is_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("kis_token.json");
        let tok = parse_token(&fixture("token.json"), TradingMode::Paper).unwrap();
        write_secret_json(&p, &tok).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(crate::storage::read_json::<Token>(&p).unwrap(), Some(tok));
    }

    #[test]
    #[ignore = "실제 KIS 실전 키로 매수가능조회만 부른다(주문 없음)"]
    fn live_cash_qty_fields() {
        let dir = crate::storage::engine_dir(crate::config::Market::Kr, TradingMode::Live);
        let c = KisClient::from_keyring(TradingMode::Live, &dir, Duration::from_millis(1500), 0, Duration::from_millis(1500)).unwrap();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let (cano, product) = c.account();
            for dvsn in ["01", "00"] {
                let q = [("CANO", cano.clone()), ("ACNT_PRDT_CD", product.clone()), ("PDNO", "114800".to_owned()), ("ORD_UNPR", "1288".to_owned()),
                    ("ORD_DVSN", dvsn.into()), ("CMA_EVLU_AMT_ICLD_YN", "N".into()), ("OVRS_ICLD_YN", "N".into())];
                let (v, _) = c.get(&c.events_dir, c.base(), "/uapi/domestic-stock/v1/trading/inquire-psbl-order", "TTTC8908R", &q, "").await.unwrap();
                println!("{dvsn}: {}", v["output"]);
            }
        });
    }
}
