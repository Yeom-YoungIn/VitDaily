# 국장 야간 보유 — 장 마감 매수 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 국장 KIS 실전 엔진이 15:22에 069500을 변동성 맞춤 수량으로 지정가 매수하고, 동시호가 체결분을 그날 일지 `overnight`에 적는다.

**Architecture:** 수량 계산은 새 순수 모듈 `overnight.rs`에 둔다. 일봉 조회는 `Broker` 트레이트에 기본 구현이 있는 메서드로 더한다. `DayRun`은 데이트레이딩 `pending`과 별개인 `overnight: Option<OvernightOrder>` 필드로 주문을 들고, `reconcile`에서 그 종목의 매수 체결을 세션 대신 이 필드로 보낸다. 세션(`session.rs`)은 바꾸지 않는다.

**Tech Stack:** Rust (Tauri 2, tokio, serde, chrono), KIS Open API

**Spec:** `docs/superpowers/specs/2026-12-17-overnight-buy-design.md`
(선행: `docs/superpowers/specs/2026-12-17-overnight-carry-design.md`, 커밋 b25f704)

## Global Constraints

- 작업 위치: 워크트리 `/Users/duaduddls15/dev/VitDaily/VitDaily-overnight-carry`, 브랜치 `feature/stock-daytrader/overnight-carry`(아침 매도 커밋 위에 이어서)
- 명령(모두 `apps/stock-daytrader/src-tauri`에서): 좁게 `cargo test overnight`, 전체 `cargo test`, 빌드 `cargo build`, 린트 `cargo clippy --all-targets`. clippy의 기존 오류 4건(commands.rs:109·597, kis.rs:219, toss.rs:854) 외에 새 경고가 없어야 한다.
- 설정 기본값은 꺼짐. 설정이 없거나 `enabled: false`면 동작이 지금과 같다.
- 적용 대상은 `market == Kr && mode == Live && !broker.mixed_account()`뿐이다.
- 기본값: `code "069500"`, `buy_time "15:22"`, `buy_deadline "15:25"`, `confirm_time "15:31"`, `target_vol_pct 0.5`, `lookback_nights 20`, `monthly_stop_pct 6.0`
- 예산은 엔진 `daily_budget_krw`, 지정가 오프셋은 `kr_limit_offset_pct`, 호가 맞춤은 `config::kr_limit_price`를 쓴다.
- 변동성은 표본 표준편차(ddof=1)다. 재생 스크립트(pandas `rolling.std`)와 같다.
- 사지 않는 날: 사용자 정지(`state.stopped_on == date`), 끄기 요청(`shutting_down`), 월 8% 정지(`state.halted`), 야간 월 손실 ≤ −(예산 × 6%), 데이트레이딩 미정리(15:25까지), 일봉 조회 실패, 0주, 휴장일
- 하루 손실 한도·데이트레이딩 쉼은 야간 매수를 막지 않는다(사용자 결정).
- 테스트는 파일 안 `#[cfg(test)]`에 두고 커밋한다(저장소 선례).
- 커밋 메시지: `feat(stock): <한국어 제목>`, 끝에 `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. 커밋은 사용자 지시가 있을 때만 한다. 아래 Commit 단계는 지시를 받은 뒤 실행한다.

## Review Focus

1. **설정 화면 저장:** 사용자가 설정 화면에서 다른 값을 저장해도 `engines.live.overnight` 블록이 사라지지 않아야 한다. 프런트는 객체를 펼쳐 저장하지만, serde 왕복으로 보존되는지 Task 1 테스트로 고정한다.
2. **일봉 행 부족:** 상장 초기나 API가 일부만 준 경우 21행 미만이다. 사지 않고 사유를 남겨야 하며 패닉이 나면 안 된다. → Task 1 테스트
3. **하루 중 같은 종목 매수 체결:** 데이트레이딩이 오늘 069500을 샀다가 15:15에 판 날, 그 아침 매수 체결이 야간분으로 잘못 잡히면 안 된다. 야간 주문 이후 늘어난 양만 세야 한다. → Task 3 테스트
4. **15:22~15:31 재시작:** 주문을 다시 내지 않고 오늘 15:15 이후 매수 체결로 `overnight`을 복구한다. → Task 4 테스트
5. **강제 정리 매도 미체결:** 15:25까지 데이트레이딩이 정리되지 않으면 사지 않는다(069500을 들고 있는데 더 사면 수량이 섞인다). → Task 3 테스트

---

### Task 1: 설정과 수량 계산

**Files:**
- Create: `apps/stock-daytrader/src-tauri/src/overnight.rs`
- Modify: `apps/stock-daytrader/src-tauri/src/lib.rs`(mod 등록), `apps/stock-daytrader/src-tauri/src/config.rs`(`EngineSettings` 271행, `Settings`, `for_engine` 519행)

**Interfaces:**
- Produces:
  - `config::OvernightSettings { enabled: bool, code: String, buy_time: String, buy_deadline: String, confirm_time: String, target_vol_pct: f64, lookback_nights: usize, monthly_stop_pct: f64 }`. `Default`는 Global Constraints의 값이고 `enabled: false`다. serde의 각 필드는 `default`.
  - `EngineSettings.overnight: Option<OvernightSettings>`(`#[serde(default, skip_serializing_if = "Option::is_none")]`), `Settings.overnight: Option<OvernightSettings>`(같은 속성). `for_engine`이 엔진 값을 `Settings.overnight`로 옮긴다.
  - `overnight::DailyBar { date: NaiveDate, open: f64, close: f64 }`(Serialize/Deserialize/Clone/Debug/PartialEq)
  - `overnight::Sizing { sigma_pct: f64, weight: f64, qty: u64 }`
  - `overnight::sizing(rows: &[DailyBar], budget_krw: f64, limit_price: u64, target_vol_pct: f64, lookback: usize) -> anyhow::Result<Sizing>`. `rows`는 날짜 오름차순이고 마지막 행이 오늘이다. 밤 수익률은 `open[i] / close[i-1] − 1`, 마지막 `lookback`개를 쓴다. `weight = min(1, target / sigma)`, `qty = floor(budget × weight / limit_price)`. 행이 `lookback + 1`개 미만이거나 가격이 0 이하이면 Err.

- [ ] **Step 1: 실패하는 테스트 작성** (`overnight.rs` 테스트 모듈)

```rust
// 종가 100 고정, 시가가 +a%/−a% 번갈아 나오는 21행
fn rows(a: f64) -> Vec<DailyBar> { /* 2026-11-01부터 21일, open = 100 × (1 ± a/100) 교대, close = 100 */ }

#[test]
fn sizing_scales_budget_by_target_over_sigma() {
    let s = sizing(&rows(1.0), 620_000.0, 80_000, 0.5, 20).unwrap();
    assert!((s.sigma_pct - 1.0 * (20.0f64 / 19.0).sqrt()).abs() < 1e-9); // 표본 표준편차
    assert_eq!(s.qty, 3); // 620,000 × 0.4873 ÷ 80,000 = 3.78
}

#[test]
fn sizing_below_one_share_is_zero() {
    assert_eq!(sizing(&rows(5.0), 620_000.0, 80_000, 0.5, 20).unwrap().qty, 0); // 비율 9.7% → 0.76주
}

#[test]
fn sizing_needs_lookback_plus_one_rows() {
    assert!(sizing(&rows(1.0)[..20], 620_000.0, 80_000, 0.5, 20).is_err());
}
```

`config.rs` 테스트 모듈에 Review Focus 1을 넣는다.

```rust
#[test]
fn overnight_block_survives_settings_round_trip() {
    // settings.json 의 engines.live 에 {"overnight":{"enabled":true}} 를 넣어 읽고 다시 직렬화하면
    // engines.live.overnight.enabled == true, code == "069500", buy_time == "15:22" 이고,
    // for_engine(Kr, Live).overnight 도 같은 값이다.
}
```

- [ ] **Step 2: 실패 확인** — `cargo test sizing_ overnight_block` 실행. 컴파일되도록 시그니처와 빈 본문(`Ok(Sizing { sigma_pct: 0.0, weight: 0.0, qty: 0 })`)을 먼저 둔다. 기대 결과는 단언 실패다. 타입 에러로 실패하는 것은 RED가 아니다.
- [ ] **Step 3: 구현** — `sizing`과 설정 구조체·`for_engine` 복사
- [ ] **Step 4: 통과 확인** — `cargo test sizing_ overnight_block` PASS, 이어서 `cargo test` 전체 PASS
- [ ] **Step 5: Commit** — `feat(stock): 야간 보유 설정과 변동성 맞춤 수량 계산`

### Task 2: KIS 일봉 조회

**Files:**
- Modify: `apps/stock-daytrader/src-tauri/src/broker.rs`(트레이트 120행 부근, `&B` 위임 185행 부근, `FakeBroker`), `apps/stock-daytrader/src-tauri/src/kis.rs`(`impl Broker for KisClient` 470행 부근)

**Interfaces:**
- Consumes: `overnight::DailyBar`
- Produces:
  - `Broker::daily_bars(&self, code: &str, end: NaiveDate, days: usize) -> impl Future<Output = anyhow::Result<Vec<DailyBar>>> + Send`. 기본 구현은 `bail!("일봉 조회 미지원")`이고, `&B` 위임을 추가한다. 반환은 날짜 오름차순, `end` 이하의 최근 `days`행이다.
  - `FakeBroker.daily: Mutex<Vec<DailyBar>>`(기본 빈 값, 비어 있으면 Err)
  - `kis::parse_daily(v: &serde_json::Value) -> anyhow::Result<Vec<DailyBar>>`

- [ ] **Step 1: KIS 문서 확인** — "국내주식기간별시세(일/주/월/년)" `GET /uapi/domestic-stock/v1/quotations/inquire-daily-itemchartprice`, TR `FHKST03010100`. 파라미터 `FID_COND_MRKT_DIV_CODE=J, FID_INPUT_ISCD, FID_INPUT_DATE_1, FID_INPUT_DATE_2, FID_PERIOD_DIV_CODE=D, FID_ORG_ADJ_PRC`를 현재 공식 문서·샘플(github koreainvestment/open-trading-api)에서 확인한다. 수정주가 값을 고르고 근거를 PR 설명에 남긴다. 기억으로 쓰지 않는다.
- [ ] **Step 2: 실패하는 테스트** (`kis.rs` 테스트 모듈)

```rust
#[test]
fn parse_daily_sorts_ascending() {
    // output2 = [{stck_bsop_date:"20261217", stck_oprc:"80825", stck_clpr:"79900"},
    //            {stck_bsop_date:"20261216", stck_oprc:"75980", stck_clpr:"78300"}]
    // → [DailyBar{2026-12-16, 75980, 78300}, DailyBar{2026-12-17, 80825, 79900}]
}

#[test]
fn parse_daily_rejects_bad_price() {
    // stck_oprc:"" 인 행이 있으면 Err
}
```

- [ ] **Step 3: 실패 확인** — `cargo test parse_daily` FAIL(단언)
- [ ] **Step 4: 구현** — `parse_daily`, KIS `daily_bars`. 기간은 `end − (days × 2 + 10)일 ~ end`, 마지막 `days`행만 쓴다. Fake는 `daily`에서 `end` 이하 마지막 `days`행을 준다.
- [ ] **Step 5: 통과 확인** — `cargo test parse_daily` PASS, `cargo test` 전체 PASS
- [ ] **Step 6: Commit** — `feat(stock): KIS 일봉 시세 조회 추가`

### Task 3: 15:22 야간 매수와 일지 기록

**Files:**
- Modify: `apps/stock-daytrader/src-tauri/src/runtime.rs`(`DayRun` 필드 990행 부근, `run_day` 루프 640~690행, `reconcile` 1196행, `record` 2040행, `finish` 2115행, 테스트 모듈)

**Interfaces:**
- Consumes: `Settings.overnight`, `overnight::sizing`, `Broker::daily_bars`, `Broker::kr_cash_qty`, `Broker::limit_buy`, `Broker::last_price`, `config::kr_limit_price`, `journal::OvernightBuy`, `journal::load_all`, `config::load_state`
- Produces:
  - `struct OvernightOrder { code: String, order_id: String, qty: u64, filled: u64, amount: f64 }`, `DayRun.overnight: Option<OvernightOrder>`, `DayRun.overnight_done: bool`(그날 시도를 끝냈는지)
  - `async fn overnight_tick(&mut self, now: NaiveTime)`. `tick` 뒤에 매 틱 호출하고, `buy_time ≤ now ≤ buy_deadline && !overnight_done`일 때만 동작한다.
  - `fn overnight_month_pnl(history: &[DayRecord], mode: TradingMode, date: NaiveDate) -> f64`
  - `record()`의 `overnight`: `self.overnight`의 `filled > 0`이면 `OvernightBuy { code, qty: filled, avg_price: amount / filled }`, 아니면 `None`

`overnight_tick`의 순서는 설계 "15:22 틱" 1~6을 따른다. 정리 미완료면 `overnight_done`을 세우지 않고 다음 틱에 다시 보며, `buy_deadline`이 지나면 "정리 미완료로 야간 매수 안 함"을 남긴다. 이 경우를 뺀 모든 판정은 첫 판정에서 `overnight_done = true`로 끝낸다. 사지 않는 사유는 `record_event(Level::Info, "Overnight", ...)`로 남긴다. 주문 접수는 `notify`로 알린다(종목·수량·지정가·σ·비율). `reconcile`에서는 `self.overnight`가 있고 체결이 (Buy, 야간 종목)이면 `dq`와 금액을 야간 주문에 더하고 세션으로 넘기지 않는다(`continue`).

- [ ] **Step 1: 실패하는 테스트 작성** — 하네스 `Day`를 쓴다. `day.settings.mode = Live`, `kr_live_order = Limit`, `overnight = Some(OvernightSettings { enabled: true, code: "122630".into(), ..Default::default() })`. Fake 분봉 종목과 맞추려고 122630을 쓴다. `broker.daily`에는 Task 1의 `rows(1.0)`과 같은 모양 21행을 넣는다(날짜는 테스트 `date()`로 끝나게).

```rust
#[test]
fn overnight_buys_at_close_and_records() {
    // run() 후:
    // calls 에 "limit:122630@…" 가 15:15 강제 정리 매도 뒤에 하나 있다
    // record().overnight == Some(OvernightBuy { code: "122630", qty: floor(1_000_000 × 0.4873 ÷ 지정가), avg_price: 10_000.0 })
    // notes 에 "계획에 없는 체결" 이 없다
    // record().realized_pnl_krw 가 overnight 끈 같은 실행과 같다 (Review Focus 3: 아침 122630 매수 체결이 야간분에 섞이지 않음)
}

#[test]
fn overnight_monthly_stop_skips_buy() {
    // 테스트 date() 가 12/01(월초)이라 같은 날 앞선 실행의 일지로 넣는다: mode Live, overnight_pnl_krw = −60_001
    // (예산 1,000,000 × 6% = 60,000 초과 손실). 재시작 병합으로 오늘 기록에 합쳐져 월 합계에 잡힌다
    // run() 후 calls 에 "limit:" 가 없고 record().overnight == None
}

#[test]
fn overnight_skipped_when_day_trade_not_flat() {
    // fail_next_sells = u32::MAX 로 15:15 강제 정리가 계속 실패하게 하면
    // 15:25 까지 주문 없음, record().overnight == None (Review Focus 5)
}
```

- [ ] **Step 2: 실패 확인** — `cargo test overnight_buys overnight_monthly overnight_skipped` 실행. 필드와 `overnight_tick` 빈 본문을 먼저 넣어 컴파일되게 하고, 단언 실패를 본다.
- [ ] **Step 3: 구현** — `overnight_tick`, `overnight_month_pnl`, `reconcile` 분기, `record`의 `overnight`, 루프에서 `day.tick(t)` 다음에 `day.overnight_tick(t)` 호출
- [ ] **Step 4: 통과 확인** — 좁게 PASS, 이어서 `cargo test` 전체 PASS(기존 테스트는 설정이 없어 영향 없음)
- [ ] **Step 5: Commit** — `feat(stock): 장 마감 동시호가 야간 매수`

### Task 4: 15:31 체결 재확인과 재시작 복구

**Files:**
- Modify: `apps/stock-daytrader/src-tauri/src/runtime.rs`(`run_day` 루프 종료부 683~690행, 시작부 `fills_baseline` 직후)

**Interfaces:**
- Consumes: Task 3의 `DayRun.overnight`, `OvernightOrder`, `Settings.overnight`
- Produces:
  - 루프가 `day_close`에서 끝난 뒤 `day.overnight.is_some()`이면 `confirm_time`까지 `wait`(실시간일 때만 실제로 잠)하고, `reconcile` → 미체결 잔량이 있으면 `cancel_order` → `finish` 순서로 진행한다. 체결 수량이 0이면 `notify("야간 매수 미체결 …")`. 체결이 있으면 `slack::fill_text`로 Slack에 알린다.
  - `fn recover_overnight(fills: &[Fill], code: &str, after: NaiveTime) -> Option<OvernightBuy>`: `after`(force_close) 이후 시각의 (Buy, code) 체결 합계로 기록을 만든다. 시작 시 `first >= force_close`이고 설정이 켜져 있고 오늘 일지에 `overnight`이 없으면, 이 결과를 `DayRun.overnight`(filled = qty, 주문번호 빈 값)로 넣고 `overnight_done = true`로 둔다. 주문은 내지 않는다.

- [ ] **Step 1: 실패하는 테스트 작성**

```rust
#[test]
fn overnight_restart_recovers_from_fills_without_new_order() {
    // 첫 실행 run() 으로 야간 매수까지 끝낸 뒤 오늘 일지에서 overnight 필드를 지우고 다시 저장한다
    // (15:22~15:31 사이에 죽어 기록을 못 한 상황)
    // run_from(t(15, 26)) 재실행 후: 두 번째 실행에서 새 "limit:" 호출이 없고 record().overnight 가 첫 실행 값과 같다
}

#[test]
fn recover_overnight_ignores_fills_before_force_close() {
    // fills = [Buy 122630 5주 @10_000 09:10, Sell 122630 5주 15:15, Buy 122630 3주 @10_100 15:30]
    // recover_overnight(&fills, "122630", t(15,15)) == Some(OvernightBuy { qty: 3, avg_price: 10_100.0, .. })
}
```

- [ ] **Step 2: 실패 확인** — `cargo test overnight_restart recover_overnight` FAIL(단언)
- [ ] **Step 3: 구현** — `recover_overnight`, 시작부 복구, 종료부 대기·재확인·취소·알림
- [ ] **Step 4: 통과 확인** — 좁게 PASS, 전체 `cargo test`, `cargo build`, `cargo clippy --all-targets`(새 경고 없음)
- [ ] **Step 5: 문서** — `docs/modules/stock-daytrader/strategy.md`의 "야간 보유분 아침 매도" 절에 매수 쪽(15:22 조건·수량·15:31 확인·켜는 방법)을 더한다. Notion SDT-DEC-45 구현 현황도 같은 내용으로 고친다(CLAUDE.md 규칙 5).
- [ ] **Step 6: Commit** — `feat(stock): 야간 매수 체결 재확인과 재시작 복구`

## 실행 뒤 운영 (코드 밖)

- 켜기 전에 사용자 확인을 받는다. `settings.json`의 `engines.live.overnight.enabled = true`를 바꾸고 앱을 재시작한다.
- 첫 실전일에 확인할 것
  - 15:22 주문 접수
  - 15:31 체결가 = 일봉 종가
  - 다음 날 08:50 매도 접수, 체결가 = 일봉 시가
- 결과를 Notion "엔진 운영 현황" 표에 반영한다.
