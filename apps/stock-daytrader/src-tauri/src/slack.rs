use std::sync::OnceLock;
use std::time::Duration;

use tokio::sync::mpsc;

use crate::broker::Side;
use crate::config::{self, Market, Zone};
use crate::kis::{KeyStore, Keychain};
use crate::storage::data_dir;

/// 키체인에 저장하는 Slack Incoming Webhook URL 항목 이름.
pub const WEBHOOK_KEY: &str = "slack_webhook";

static QUEUE: OnceLock<mpsc::UnboundedSender<String>> = OnceLock::new();

/// 한 작업이 큐를 순서대로 보내 체결·매도 완료 알림 순서가 뒤바뀌지 않는다.
pub fn start() {
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    if QUEUE.set(tx).is_err() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let client = reqwest::Client::new();
        while let Some(text) = rx.recv().await {
            if let Err(e) = post(&client, &text).await {
                log::error!("slack failed: {e:#}");
            }
        }
    });
}

/// 실패해도 매매를 막지 않는다(로그만 남긴다).
pub fn send(text: String) {
    if let Some(q) = QUEUE.get() {
        let _ = q.send(text);
    }
}

pub fn webhook() -> anyhow::Result<Option<String>> {
    Keychain.get(WEBHOOK_KEY)
}

/// 미등록이면 보내지 않는다.
async fn post(client: &reqwest::Client, text: &str) -> anyhow::Result<()> {
    match webhook()? {
        Some(url) => post_to(client, url, text).await,
        None => Ok(()),
    }
}

/// 큐를 거치지 않고 바로 보내 결과를 돌려준다(설정 화면 테스트 전송용).
pub async fn send_now(text: &str) -> Result<(), String> {
    let url = webhook().map_err(|e| format!("키체인 읽기 실패(Slack): {e:#}"))?.ok_or("Slack URL이 등록되지 않았습니다")?;
    post_to(&reqwest::Client::new(), url, text).await.map_err(|e| format!("Slack 전송 실패: {e:#}"))
}

async fn post_to(client: &reqwest::Client, url: String, text: &str) -> anyhow::Result<()> {
    let timeout = Duration::from_millis(config::load_settings(&data_dir())?.slack_timeout_ms);
    // Webhook URL 자체가 비밀이라 에러 로그에 URL을 남기지 않는다.
    client.post(url).timeout(timeout).json(&serde_json::json!({ "text": text })).send().await
        .and_then(|r| r.error_for_status()).map_err(|e| e.without_url())?;
    Ok(())
}

pub fn validate_webhook(url: &str) -> Result<(), String> {
    if url.starts_with("https://hooks.slack.com/") {
        Ok(())
    } else {
        Err("Slack Webhook URL은 https://hooks.slack.com/ 으로 시작해야 합니다".into())
    }
}

pub fn label(name: &str, code: &str) -> String {
    if name.is_empty() { code.into() } else { format!("{name}({code})") }
}

pub fn fill_text(market: Market, side: Side, label: &str, qty: impl std::fmt::Display, price: f64) -> String {
    let side = match side {
        Side::Buy => "매수",
        Side::Sell => "매도",
    };
    let unit = if market == Market::Btc { " BTC" } else { "주" };
    format!("{side} 체결 · {label} · {qty}{unit} · {}", money(market, price, false))
}

pub fn sell_done_text(market: Market, label: &str, pnl: f64) -> String {
    format!("매도 완료 · {label} · 손익 {}", money(market, pnl, true))
}

/// 국장은 원 단위 천 단위 쉼표, 미장은 센트까지. 부호는 반올림한 값으로 정한다.
pub(crate) fn money(market: Market, v: f64, signed: bool) -> String {
    let (r, body) = match market.zone() {
        Zone::Kr => {
            let r = v.round();
            let digits = (r.abs() as u64).to_string();
            let mut out = String::new();
            for (i, c) in digits.chars().enumerate() {
                if i > 0 && (digits.len() - i).is_multiple_of(3) {
                    out.push(',');
                }
                out.push(c);
            }
            (r, format!("{out}원"))
        }
        Zone::Us => {
            let r = (v * 100.0).round() / 100.0;
            (r, format!("${:.2}", r.abs()))
        }
    };
    let sign = if r < 0.0 { "-" } else if signed && r > 0.0 { "+" } else { "" };
    format!("{sign}{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kr_fill_text_shows_name_code_qty_and_won() {
        let text = fill_text(Market::Kr, Side::Buy, &label("KODEX 200", "069500"), 10, 35_420.0);
        assert_eq!(text, "매수 체결 · KODEX 200(069500) · 10주 · 35,420원");
    }

    #[test]
    fn us_sell_done_shows_signed_dollars_and_code_only_without_name() {
        assert_eq!(sell_done_text(Market::Us, &label("", "TQQQ"), -5.2), "매도 완료 · TQQQ · 손익 -$5.20");
    }
}
