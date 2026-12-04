//! KIS 해외주식(미국) 브로커. tr_id·파라미터·응답 필드는 koreainvestment/open-trading-api 의
//! examples_llm/overseas_stock 예제 기준이다. 토큰·호출 간격은 같은 모드의 국장 `KisClient`와 공유한다.
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::bail;
use chrono::{NaiveDate, NaiveTime};
use serde_json::{json, Value};

use crate::broker::{Balance, Broker, Fill, MinuteBars, Position, Side};
use crate::clock::is_weekend;
use crate::config::{Market, TradingMode};
use crate::kis::{check, hms, num, rows, str_field, CtxKeys, KisClient};
use crate::strategy::Bar;

const CTX200: CtxKeys = ["CTX_AREA_FK200", "CTX_AREA_NK200", "ctx_area_fk200", "ctx_area_nk200"];

pub struct KisUs {
    kis: Arc<KisClient>,
    /// 미장 엔진 폴더. 한도 초과 재시도 이벤트를 여기에 쓴다.
    events_dir: PathBuf,
    /// 주문 거래소 코드(NASD 등)
    exchange: String,
    index_code: String,
    limit_offset_pct: f64,
}

impl KisUs {
    pub fn new(kis: Arc<KisClient>, events_dir: PathBuf, exchange: String, index_code: String, limit_offset_pct: f64) -> Self {
        Self { kis, events_dir, exchange, index_code, limit_offset_pct }
    }

    async fn get(&self, path: &str, tr_id: &str, q: &[(&str, String)]) -> anyhow::Result<Value> {
        Ok(self.kis.get(&self.events_dir, self.kis.base(), path, tr_id, q, "").await?.0)
    }

    /// 현재가(HHDFS00000300, 실전·모의 공통)
    async fn last_price(&self, code: &str) -> anyhow::Result<f64> {
        let q = [("AUTH", String::new()), ("EXCD", quote_exchange(&self.exchange)?.to_string()), ("SYMB", code.to_string())];
        parse_price(&self.get("/uapi/overseas-price/v1/quotations/price", "HHDFS00000300", &q).await?)
    }

    /// 실전은 해외주식분봉조회(HHDFS76950200). 모의 서버 지원이 확인되지 않아 모의는 현재가를 그 분의 봉 하나로 쓴다.
    async fn bars(&self, code: &str) -> anyhow::Result<Vec<Bar>> {
        let now = Market::Us.now();
        if self.kis.mode() == TradingMode::Paper {
            let p = self.last_price(code).await?;
            use chrono::Timelike;
            let time = NaiveTime::from_hms_opt(now.hour(), now.minute(), 0).expect("valid time");
            return Ok(vec![Bar { time, open: p, high: p, low: p, close: p, volume: 0 }]);
        }
        let s = |v: &str| v.to_string();
        let q = [
            ("AUTH", s("")),
            ("EXCD", quote_exchange(&self.exchange)?.to_string()),
            ("SYMB", code.to_string()),
            ("NMIN", s("1")),
            ("PINC", s("0")),
            ("NEXT", s("")),
            ("NREC", s("120")),
            ("FILL", s("")),
            ("KEYB", s("")),
        ];
        parse_minute_bars(&self.get("/uapi/overseas-price/v1/quotations/inquire-time-itemchartprice", "HHDFS76950200", &q).await?, now.date_naive())
    }

    async fn order(&self, side: Side, code: &str, qty: u64) -> anyhow::Result<String> {
        let price = limit_price(side, self.last_price(code).await?, self.limit_offset_pct)?;
        let (cano, prdt) = self.kis.account();
        // 모의 매도 tr_id는 공식 예제 주석 기준(VTTT1001U)이다. 예제 코드의 "V"+실전 규칙(VTTT1006U)과 다르다.
        let (tr, sll_type) = match side {
            Side::Buy => (self.kis.tr("TTTT1002U", "VTTT1002U"), ""),
            Side::Sell => (self.kis.tr("TTTT1006U", "VTTT1001U"), "00"),
        };
        let body = json!({
            "CANO": cano, "ACNT_PRDT_CD": prdt, "OVRS_EXCG_CD": self.exchange, "PDNO": code,
            "ORD_QTY": qty.to_string(), "OVRS_ORD_UNPR": price, "CTAC_TLNO": "", "MGCO_APTM_ODNO": "",
            "SLL_TYPE": sll_type, "ORD_SVR_DVSN_CD": "0", "ORD_DVSN": "00",
        });
        let odno = parse_order(&self.kis.post("/uapi/overseas-stock/v1/trading/order", tr, body).await?)?;
        log::info!("us order {side:?} {code} x{qty} @{price} accepted: {odno}");
        // 취소에 종목·수량이 필요해 주문번호에 함께 담는다.
        Ok(format!("{odno}:{code}:{qty}"))
    }
}

/// 주문 거래소 코드 → 시세 거래소 코드
fn quote_exchange(order: &str) -> anyhow::Result<&'static str> {
    Ok(match order {
        "NASD" => "NAS",
        "NYSE" => "NYS",
        "AMEX" => "AMS",
        other => bail!("지원하지 않는 미국 거래소 코드 {other}"),
    })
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

/// "10.00000000" 같은 소수 표기 수량. 1주 단위만 다룬다.
fn whole_qty(v: &Value, k: &str) -> anyhow::Result<u64> {
    let q = num(v, k)?;
    if q < 0.0 || q.fract() != 0.0 {
        bail!("{k}={q}: 1주 단위가 아닌 수량");
    }
    Ok(q as u64)
}

pub(crate) fn parse_price(v: &Value) -> anyhow::Result<f64> {
    check(v)?;
    let last = num(&v["output"], "last")?;
    if last.is_nan() || last <= 0.0 {
        bail!("현재가 없음: {last}");
    }
    Ok(last)
}

/// 응답은 최신순이다. 현지(미국 동부) 날짜 `date` 행만 시각 오름차순으로 돌려준다.
pub(crate) fn parse_minute_bars(v: &Value, date: NaiveDate) -> anyhow::Result<Vec<Bar>> {
    check(v)?;
    let ymd = date.format("%Y%m%d").to_string();
    let mut bars = std::collections::BTreeMap::new();
    for r in rows(v, "output2")?.iter().filter(|r| r["xymd"].as_str() == Some(ymd.as_str())) {
        let time = hms(r, "xhms")?;
        bars.insert(time, Bar { time, open: num(r, "open")?, high: num(r, "high")?, low: num(r, "low")?, close: num(r, "last")?, volume: whole_qty(r, "evol")? });
    }
    Ok(bars.into_values().collect())
}

pub(crate) fn parse_order(v: &Value) -> anyhow::Result<String> {
    check(v)?;
    Ok(str_field(&v["output"], "ODNO")?.to_string())
}

/// 체결기준현재잔고(외화). 예수금·환율은 USD 행(output2), 총평가 = 예수금 + 보유 평가금액.
pub(crate) fn parse_balance(v: &Value) -> anyhow::Result<Balance> {
    check(v)?;
    let mut positions = Vec::new();
    for r in rows(v, "output1")? {
        let qty = whole_qty(r, "cblc_qty13")?;
        if qty == 0 {
            continue;
        }
        positions.push(Position {
            code: str_field(r, "pdno")?.to_string(),
            name: str_field(r, "prdt_name").unwrap_or_default().to_string(),
            qty,
            avg_price: num(r, "avg_unpr3")?,
            current_price: num(r, "ovrs_now_pric1")?,
            eval_krw: num(r, "frcr_evlu_amt2")?,
        });
    }
    let usd = rows(v, "output2")?.iter().find(|r| r["crcy_cd"].as_str() == Some("USD"));
    let cash = usd.map(|r| num(r, "frcr_dncl_amt_2")).transpose()?.unwrap_or(0.0);
    let positive = |x: anyhow::Result<f64>| x.ok().filter(|x| *x > 0.0);
    let fx_krw = usd
        .and_then(|r| positive(num(r, "frst_bltn_exrt")))
        .or_else(|| rows(v, "output1").ok()?.iter().find_map(|r| positive(num(r, "bass_exrt"))));
    let total = cash + positions.iter().map(|p| p.eval_krw).sum::<f64>();
    Ok(Balance { positions, cash_krw: cash, total_eval_krw: total, fx_krw })
}

/// 주문별 누적 체결(FT체결수량·FT체결금액). 시각은 주문시각(ord_tmd)이다.
pub(crate) fn parse_fills(v: &Value) -> anyhow::Result<Vec<Fill>> {
    check(v)?;
    let mut out = Vec::new();
    for r in rows(v, "output")? {
        let q = whole_qty(r, "ft_ccld_qty")?;
        if q == 0 {
            continue;
        }
        let side = match str_field(r, "sll_buy_dvsn_cd")? {
            "01" => Side::Sell,
            "02" => Side::Buy,
            other => bail!("unknown sll_buy_dvsn_cd {other}"),
        };
        out.push(Fill { side, code: str_field(r, "pdno")?.to_string(), qty: q, price: num(r, "ft_ccld_amt3")? / q as f64, time: hms(r, "ord_tmd")? });
    }
    Ok(out)
}

impl Broker for KisUs {
    async fn is_trading_day(&self, date: NaiveDate) -> anyhow::Result<bool> {
        // 해외 휴장일 조회 API가 없어(해외결제일자조회 CTOS5011R은 결제일 표) 주말만 거른다.
        log::warn!("us: holiday API unavailable, checking weekends only for {date}");
        Ok(!is_weekend(date))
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
        let mut parts = order_id.splitn(3, ':');
        let (Some(odno), Some(code), Some(qty)) = (parts.next(), parts.next(), parts.next()) else { bail!("bad order id {order_id}") };
        let (cano, prdt) = self.kis.account();
        let body = json!({
            "CANO": cano, "ACNT_PRDT_CD": prdt, "OVRS_EXCG_CD": self.exchange, "PDNO": code,
            "ORGN_ODNO": odno, "RVSE_CNCL_DVSN_CD": "02", "ORD_QTY": qty, "OVRS_ORD_UNPR": "0",
            "MGCO_APTM_ODNO": "", "ORD_SVR_DVSN_CD": "0",
        });
        self.kis.post("/uapi/overseas-stock/v1/trading/order-rvsecncl", self.kis.tr("TTTT1004U", "VTTT1004U"), body).await?;
        log::info!("us cancel requested for {order_id}");
        Ok(())
    }

    async fn balance(&self) -> anyhow::Result<Balance> {
        let (cano, prdt) = self.kis.account();
        let s = |v: &str| v.to_string();
        let q = [
            ("CANO", cano),
            ("ACNT_PRDT_CD", prdt),
            ("WCRC_FRCR_DVSN_CD", s("02")),
            ("NATN_CD", s("840")),
            ("TR_MKET_CD", s("00")),
            ("INQR_DVSN_CD", s("00")),
        ];
        parse_balance(&self.get("/uapi/overseas-stock/v1/trading/inquire-present-balance", self.kis.tr("CTRP6504R", "VTRP6504R"), &q).await?)
    }

    fn api_latency_ms(&self) -> Option<u64> {
        self.kis.api_latency_ms()
    }

    async fn last_price(&self, code: &str) -> anyhow::Result<f64> {
        KisUs::last_price(self, code).await
    }

    async fn today_fills(&self) -> anyhow::Result<Vec<Fill>> {
        let (cano, prdt) = self.kis.account();
        let ymd = Market::Us.now().format("%Y%m%d").to_string();
        // 모의는 종목·거래소·구분 필터를 못 쓰고 전체 조회만 된다.
        let paper = self.kis.mode() == TradingMode::Paper;
        let all = |live: &str| if paper { String::new() } else { live.to_string() };
        let q = vec![
            ("CANO", cano),
            ("ACNT_PRDT_CD", prdt),
            ("PDNO", all("%")),
            ("ORD_STRT_DT", ymd.clone()),
            ("ORD_END_DT", ymd),
            ("SLL_BUY_DVSN", "00".to_string()),
            ("CCLD_NCCS_DVSN", "00".to_string()),
            ("OVRS_EXCG_CD", all(&self.exchange)),
            ("SORT_SQN", "DS".to_string()),
            ("ORD_DT", String::new()),
            ("ORD_GNO_BRNO", String::new()),
            ("ODNO", String::new()),
        ];
        let pages = self.kis.get_pages(&self.events_dir, "/uapi/overseas-stock/v1/trading/inquire-ccnl", self.kis.tr("TTTS3035R", "VTTS3035R"), q, CTX200).await?;
        let mut out = Vec::new();
        for p in &pages {
            out.extend(parse_fills(p)?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::broker::Rejected;
    use std::path::Path;

    fn fixture(name: &str) -> Value {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kis").join(name);
        serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
    }

    #[test]
    fn limit_price_rounds_buy_up_and_sell_down_to_cents() {
        assert_eq!(limit_price(Side::Buy, 80.004, 0.3).unwrap(), "80.25");
        assert_eq!(limit_price(Side::Sell, 80.004, 0.3).unwrap(), "79.76");
        assert_eq!(limit_price(Side::Buy, 10.0, 0.0).unwrap(), "10.00", "부동소수 오차로 한 센트 올리지 않는다");
        assert!(limit_price(Side::Buy, 0.0, 0.3).is_err(), "현재가를 모르면 주문하지 않는다");
        assert!(limit_price(Side::Sell, f64::NAN, 0.3).is_err());
    }

    #[test]
    fn parses_price_and_order() {
        assert_eq!(parse_price(&fixture("us_price.json")).unwrap(), 80.004);
        assert_eq!(parse_order(&fixture("us_order.json")).unwrap(), "0030138295");
        let err = parse_order(&fixture("error.json")).unwrap_err();
        assert!(err.downcast_ref::<Rejected>().is_some(), "rt_cd 실패는 확실한 거부다");
        let mut blank = fixture("us_price.json");
        blank["output"]["last"] = json!("");
        assert!(parse_price(&blank).is_err(), "빈 현재가는 실패");
    }

    #[test]
    fn parses_minute_bars_of_new_york_date_ascending() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        let bars = parse_minute_bars(&fixture("us_minute_bars.json"), d).unwrap();
        let t = |s| NaiveTime::parse_from_str(s, "%H%M%S").unwrap();
        assert_eq!(bars.iter().map(|b| b.time).collect::<Vec<_>>(), [t("093100"), t("093200")], "전일 행 제외, 오름차순");
        assert_eq!((bars[1].open, bars[1].close, bars[1].volume), (520.1, 520.3, 1200));
        assert!(parse_minute_bars(&fixture("error.json"), d).is_err());
    }

    #[test]
    fn parses_present_balance_in_dollars_with_fx() {
        let b = parse_balance(&fixture("us_present_balance.json")).unwrap();
        assert_eq!(b.positions, [Position { code: "TQQQ".into(), name: "PROSHARES ULTRAPRO QQQ".into(), qty: 10, avg_price: 80.0, current_price: 81.0, eval_krw: 810.0 }]);
        assert_eq!((b.cash_krw, b.total_eval_krw, b.fx_krw), (1190.0, 2000.0, Some(1385.2)));
        let mut no_fx = fixture("us_present_balance.json");
        no_fx["output2"] = json!([]);
        no_fx["output1"][0]["bass_exrt"] = json!("0");
        let b = parse_balance(&no_fx).unwrap();
        assert_eq!((b.cash_krw, b.fx_krw), (0.0, None), "환율을 못 얻으면 원화 표시를 생략한다");
        assert!(parse_balance(&fixture("error.json")).is_err());
    }

    #[test]
    fn parses_fills_skipping_unfilled() {
        let fills = parse_fills(&fixture("us_ccnl.json")).unwrap();
        let t = |s| NaiveTime::parse_from_str(s, "%H%M%S").unwrap();
        assert_eq!(fills, [
            Fill { side: Side::Sell, code: "TQQQ".into(), qty: 10, price: 81.0, time: t("154500") },
            Fill { side: Side::Buy, code: "TQQQ".into(), qty: 10, price: 80.0, time: t("093501") },
        ]);
        let mut odd = fixture("us_ccnl.json");
        odd["output"][0]["sll_buy_dvsn_cd"] = json!("09");
        assert!(parse_fills(&odd).is_err());
    }

    #[test]
    fn quote_exchange_maps_order_codes() {
        assert_eq!(quote_exchange("NASD").unwrap(), "NAS");
        assert!(quote_exchange("XXXX").is_err());
    }
}
