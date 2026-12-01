# Stock Daytrader MVP 구현 계획 (계획 1/2)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** KIS 모의투자 계좌에서 "판단 파일 수집 → 가중 투표 → 기본 방식으로 장중 매매 → 손절 3겹 → 15:15 정리 → 일지·채점·컨텍스트 작성"이 매 거래일 무인으로 도는 Tauri 앱을 만든다.

**Architecture:** `apps/stock-daytrader/`에 Tauri 2 앱을 새로 만든다. 판단·투표·채점·전략·위험·세션 엔진은 I/O 없는 순수 모듈로 두고, KIS 연동은 `Broker` trait 뒤에 숨긴다. 그래서 계획 2의 백테스트가 같은 `DaySession`을 과거 분봉으로 재생할 수 있다. 런타임 루프는 1분마다 엔진에 분봉을 넣고, 엔진이 낸 `Action`을 Broker로 실행한다.

**Tech Stack:** Tauri 2, Rust(tokio, reqwest, serde, chrono, keyring, dirs, tauri-plugin-notification, tauri-plugin-log), React 19 + TypeScript + Tailwind 4 (VitDaily와 같은 버전대)

**Spec:** `docs/superpowers/specs/2026-12-01-stock-daytrading-design.md`

**범위 밖 (계획 2):** 백테스트 CLI, 기법 후보 조사, 장 유형별 방식 교체. 계획 1은 계획 2가 쓸 수 있도록 분봉을 매일 저장만 한다.

## Global Constraints

- 커밋은 **사용자가 지시한 경우에만** 한다. 각 Task의 "커밋" 단계는 지시가 있을 때 쓸 메시지 규약이다. 형식은 Conventional Commits, type은 영어, 제목은 한국어, scope는 `stock`.
- 실행 환경은 macOS. 데이터 폴더는 `dirs::data_dir()/stock-daytrader` (= `~/Library/Application Support/stock-daytrader/`)로 고정한다.
- 시간은 모두 KST(UTC+9, 서머타임 없음)로 다룬다. `chrono::FixedOffset::east_opt(9*3600)`를 쓰고 tz 크레이트는 추가하지 않는다.
- 튜닝값은 코드 상수로 두지 않고 모두 `Settings`(settings.json)에 둔다. 기본값은 아래와 같다.
  - **시각:** 판단 마감 08:45, 계획 08:50, 진입 시작 09:05, 판단 틀림 감지 마감 10:00, 강제 정리 15:15, 일 마감 15:30
  - **투표:** 적중률 창 20거래일, 상위 3개 모델, 최소 득표율 0.6, 확신도 반영 false
  - **채점:** 장 유형 기준 시가 대비 ±0.5%
  - **위험:** 거래별 손절 1.5%, 일일 손실 2.0%(투입금 기준), 판단 틀림 0.7%, 횡보 판단 틀림 ±1.0%, 월 누적 손실 8.0%(월초 계좌 평가액 기준), 하루 진입 최대 3회
  - **매핑:** 상승 → 122630 + OpenEntry, 하락 → 252670 + OpenEntry, 횡보 → 069500 + RangeRevert(밴드 0.3%)
  - **컨텍스트:** 최근 10일, 과거 표 60일
- 판단 파일 계약은 `apps/stock-daytrader/orca/judgment-prompt.md` 5절이다. 앱은 `status != "ok"`, 마감 이후 `written_at`, 파싱 실패, `date` 불일치 파일을 무시한다.
- 앱은 LLM을 호출하지 않는다. 사용하는 외부 호출은 KIS Open API뿐이다.
- KIS 엔드포인트, TR ID, 필드명은 **기억으로 쓰지 말고 KIS API 포털(apiportal.koreainvestment.com)의 현재 문서로 확인**한다. 실전(`T…`)과 모의(`V…`)의 TR ID가 다르다.
- 실패를 조용히 넘기지 않는다. 주문 실패나 정리 실패는 로그와 macOS 알림을 남긴다.
- 테스트는 동작마다 정상 1개와 대표 실패 1개를 둔다. 실패를 눈으로 확인한 뒤 구현한다.
- 확신이 없으면 쉬는 것(Rest)이 기본이다. 거래 여부가 애매한 모든 분기는 Rest로 떨어져야 한다.

## Review Focus

1. **늦게 쓰였거나 반쯤 쓰인 판단 파일** (`.tmp` 남음, 08:45 이후 `written_at`) → 무시해야 한다. Task 2에 테스트가 있다.
2. **강제 정리 매도가 실패하거나 일부만 체결됨** → 다음 틱에 남은 수량을 다시 매도하고, 3회 실패하면 알림을 보낸다. Task 8과 Task 10에 테스트가 있다.
3. **앱이 장중에 늦게 켜지거나 전날 보유분이 남아 있음** → 신규 진입 없이 정리만 한다. Task 10의 `startup_mode` 테스트가 있다.
4. **주말·휴장일** → 판단 수집, 매매, 채점을 하지 않는다. 다만 컨텍스트 파일은 덮어쓰지 않고 유지한다. Task 10에 테스트가 있다.
5. **가격이 손절가를 갭으로 뚫음** → 손절가가 아니라 실제 체결가로 실현 손익을 계산하고, 그 손실이 일일 한도에 반영되어야 한다. Task 8에 테스트가 있다.

---

## 파일 구조

```
apps/stock-daytrader/
  package.json, vite.config.ts(포트 1424), index.html, tsconfig*.json
  src/App.tsx                 메인 화면(대시보드) + 설정 토글
  src/components/Dashboard.tsx
  src/components/Settings.tsx
  src/types.ts                Tauri 명령 응답 타입
  orca/judgment-prompt.md     (이미 있음, Task 9에서 컨텍스트 경로만 수정)
  launchd/kr.stock-daytrader.plist  재실행 감시
  src-tauri/
    Cargo.toml, tauri.conf.json, build.rs, capabilities/default.json
    src/main.rs, lib.rs
    src/clock.rs        KST 시각, 주말 판정, "HH:MM" 파싱
    src/config.rs       Settings, RuntimeState 로드/저장
    src/storage.rs      데이터 폴더 경로, 원자적 JSON 쓰기
    src/judgment.rs     판단 파일 타입·로드·검증
    src/scoring.rs      실제 장 유형, 모델별 이동 적중률
    src/vote.rs         가중 투표 → Decision
    src/strategy.rs     Strategy trait, OpenEntry, RangeRevert
    src/risk.rs         손절 3겹, 강제 정리, 진입 횟수, 월 정지
    src/session.rs      DaySession: 하루 상태 기계 (백테스트 재사용 대상)
    src/broker.rs       Broker trait + 공용 타입
    src/kis.rs          KIS 구현 (토큰, 시세, 주문, 잔고, 휴장일)
    src/journal.rs      DayRecord 저장/로드
    src/context.rs      context/latest.json 생성
    src/runtime.rs      일일 루프, 시작 복구, caffeinate, 알림
    src/commands.rs     Tauri 명령
```

---

### Task 1: 앱 골격 + clock / storage / config

**Files:**
- Create: `apps/stock-daytrader/` 전체 골격 (`npm create tauri-app@latest`, React + TypeScript 템플릿, 패키지 매니저 npm)
- Create: `src-tauri/src/clock.rs`, `src-tauri/src/storage.rs`, `src-tauri/src/config.rs`
- Modify: 루트 `README.md`에 앱 한 줄 추가

**Interfaces:**
- Produces:
  - `clock::kst() -> FixedOffset`
  - `clock::now_kst() -> DateTime<FixedOffset>`
  - `clock::is_weekend(d: NaiveDate) -> bool`
  - `clock::parse_hm(s: &str) -> anyhow::Result<NaiveTime>`
  - `storage::data_dir() -> PathBuf`
  - `storage::write_json_atomic<T: Serialize>(path: &Path, v: &T) -> anyhow::Result<()>` (tmp에 쓴 뒤 rename)
  - `storage::read_json<T: DeserializeOwned>(path: &Path) -> anyhow::Result<Option<T>>` (파일이 없으면 `None`)
  - `config::Settings` (필드는 아래), `Settings::default()`, `config::load_settings(dir: &Path) -> anyhow::Result<Settings>`, `config::save_settings(dir: &Path, s: &Settings) -> anyhow::Result<()>`
  - `config::RuntimeState { halted: bool, monthly_baseline: Option<MonthlyBaseline { month: String /* "YYYY-MM" */, value_krw: f64 }>, stopped_on: Option<NaiveDate> }` + `load_state` / `save_state`
  - `Settings` 하위 구조체:
    - `mode: TradingMode { Paper, Live }`
    - `daily_budget_krw: u64`
    - `times: Times { judge_deadline, plan, entry_start, invalidation_until, force_close, day_close: String }`
    - `vote: VoteSettings { window_days: usize, top_k: usize, min_share: f64, use_confidence: bool }`
    - `scoring: ScoringSettings { regime_threshold_pct: f64 }`
    - `risk: RiskSettings { per_trade_stop_pct, daily_loss_pct, invalidation_move_pct, sideways_invalidation_pct, monthly_loss_pct: f64, max_entries_per_day: u32 }`
    - `mapping: Mapping { up, down, sideways: Instrument { code: String, strategy: StrategyKind } }`
    - `context: ContextSettings { recent_days: usize, history_days: usize }`
  - `StrategyKind`는 Task 5에서 정의한다. Task 1에서는 `strategy.rs`에 enum만 먼저 만든다: `#[serde(tag = "kind")] enum StrategyKind { OpenEntry, RangeRevert { band_pct: f64 } }`.

- [ ] **Step 1:** 골격을 생성한다. 앱 이름 `stock-daytrader`, identifier `kr.stock-daytrader`, devUrl 포트 1424, HMR 포트 1425로 설정해 VitDaily(1422)와 겹치지 않게 한다. 의존성은 Tech Stack에 적은 것만 추가한다.
- [ ] **Step 2: 실패 테스트 작성** (`config.rs`의 `#[cfg(test)]`)
  - `settings_roundtrip_keeps_defaults`: 임시 폴더에 `save_settings(Settings::default())` → `load_settings` 결과가 같고, `risk.per_trade_stop_pct == 1.5`, `mapping.up.code == "122630"`, `times.force_close == "15:15"`.
  - `load_settings_missing_file_returns_default`: 빈 폴더에서 `load_settings` 결과가 `Settings::default()`.
  - `storage.rs`의 `atomic_write_leaves_no_tmp`: 쓰기 후 `*.tmp` 파일이 없고 내용이 읽힌다.
  - `clock.rs`의 `weekend_detection`: 2026-12-05(토)는 true, 2026-12-07(월)은 false.
- [ ] **Step 3:** `cd apps/stock-daytrader/src-tauri && cargo test` → 위 테스트가 미구현으로 FAIL하는지 확인한다(컴파일 에러가 아니라 단언 실패 또는 `todo!()` 패닉이어야 한다).
- [ ] **Step 4:** 구현한다. 임시 폴더 테스트를 위해 `tempfile`을 dev-dependency로 추가한다.
- [ ] **Step 5:** `cargo test` PASS, `npm run build` 통과를 확인한다.
- [ ] **Step 6: 커밋** `feat(stock): 데이트레이딩 앱 골격과 설정 저장소 추가`

---

### Task 2: 판단 파일 로드·검증

**Files:**
- Create: `src-tauri/src/judgment.rs`
- Test: 같은 파일 `#[cfg(test)]`, 픽스처 `src-tauri/tests/fixtures/judgments/2026-12-02/*.json`

**Interfaces:**
- Consumes: `storage::data_dir`, `clock::kst`
- Produces:
  - `enum Regime { Up, Down, Sideways }` (`serde(rename_all = "lowercase")`, `Hash + Eq + Copy`)
  - `enum JudgmentStatus { Ok, MarketClosed, InsufficientData }` (`snake_case`)
  - `struct Indicators { sp500_pct, nasdaq_pct, dow_pct, sox_pct, us_futures_pct, usdkrw, usdkrw_change_pct, kospi200_prev_pct, foreign_net_buy_krw_bn: Option<f64> }`
  - `struct Judgment { schema_version: u32, date: NaiveDate, model_id: String, status: JudgmentStatus, regime: Option<Regime>, confidence: Option<f64>, reasons: Vec<String>, indicators: Indicators, events_today: Vec<String>, sources: Vec<String>, written_at: DateTime<FixedOffset> }`
  - `fn load_judgments(dir: &Path, date: NaiveDate, deadline: DateTime<FixedOffset>) -> Vec<Judgment>`: `dir/judgments/<date>/*.json`만 읽는다(`.tmp` 제외). 무효 파일은 `log::warn!`으로 이유를 남기고 건너뛴다. 유효 조건은 `status == Ok && regime.is_some() && date 일치 && written_at <= deadline`.

- [ ] **Step 1: 실패 테스트**
  - `loads_valid_judgment`: 정상 파일 1개 → 길이 1, `regime == Some(Up)`.
  - `skips_late_tmp_and_closed`: 08:46 작성 파일, `x.json.tmp`, `status: "market_closed"`, 깨진 JSON → 모두 제외되어 결과가 빈 Vec.
- [ ] **Step 2:** `cargo test judgment` FAIL을 확인한다.
- [ ] **Step 3:** 구현한다.
- [ ] **Step 4:** `cargo test judgment` PASS를 확인한다.
- [ ] **Step 5: 커밋** `feat(stock): 판단 파일 로드와 검증 추가`

---

### Task 3: 채점

**Files:**
- Create: `src-tauri/src/scoring.rs`

**Interfaces:**
- Consumes: `Regime`, `journal::DayRecord` (Task 9에서 정의). 순서 의존을 피하기 위해 이 Task는 입력을 `&[ScoredDay]`로 받는다.
- Produces:
  - `fn actual_regime(open: f64, close: f64, threshold_pct: f64) -> Regime`: 변화율 ≥ +threshold면 Up, ≤ −threshold면 Down, 그 외 Sideways.
  - `struct ScoredDay { date: NaiveDate, actual: Regime, picks: Vec<(String /*model_id*/, Regime)> }`
  - `struct ModelScore { model_id: String, hits: u32, total: u32, accuracy: f64 }`
  - `fn rolling_scores(days: &[ScoredDay], window: usize) -> Vec<ModelScore>`: 날짜 기준 최근 `window`개의 ScoredDay만 쓴다. 모델별 hits/total을 세고, accuracy 내림차순, 같으면 model_id 오름차순으로 정렬한다.

- [ ] **Step 1: 실패 테스트**
  - `actual_regime_thresholds`: (100 → 100.5)는 Up, (100 → 99.5)는 Down, (100 → 100.49)는 Sideways.
  - `rolling_scores_uses_only_window`: 25일 데이터에서 앞 5일은 모델 A만 전부 적중, 뒤 20일은 A가 전부 오답. `window = 20`이면 A의 accuracy가 0.0, total이 20.
- [ ] **Step 2:** FAIL을 확인한다. **Step 3:** 구현한다. **Step 4:** PASS를 확인한다.
- [ ] **Step 5: 커밋** `feat(stock): 장 유형 채점과 모델 적중률 추가`

---

### Task 4: 가중 투표

**Files:**
- Create: `src-tauri/src/vote.rs`

**Interfaces:**
- Consumes: `Judgment`, `Regime`, `ModelScore`, `VoteSettings`
- Produces:
  - `enum Decision { Trade { regime: Regime, share: f64, voters: Vec<String> }, Rest { reason: RestReason } }` (Serialize/Deserialize)
  - `enum RestReason { NoJudgments, LowShare { share: f64 }, Halted, StoppedByUser, NotTradingDay, StartedLate }`
  - `fn decide(judgments: &[Judgment], scores: &[ModelScore], s: &VoteSettings) -> Decision`

알고리즘 (테스트가 정하지 않는 부분):
```
ranked = scores 중 total >= s.window_days 이고 judgments에 있는 모델
if ranked.len() >= s.top_k:
    voters = ranked 상위 top_k, weight = accuracy
else:
    voters = judgments 전부, weight = 1.0        # 초기 상태: 같은 가중치
if s.use_confidence: weight *= confidence.unwrap_or(0.0)
share[regime] = Σweight / Σ전체weight            # 전체 weight가 0이면 Rest(NoJudgments)
top = argmax share
share[top] < s.min_share → Rest(LowShare), 아니면 Trade
```
설계 6.3의 "상승과 하락이 맞서면 쉰다"는 `min_share ≥ 0.5`이면 LowShare에 포함되므로 별도 분기를 두지 않는다.

- [ ] **Step 1: 실패 테스트**
  - `top_k_weighted_vote_trades`: 4개 모델 모두 total 20. 정확도 0.7(Up), 0.6(Up), 0.5(Down), 0.2(Down). top_k 3 → Up share = 1.3/1.8 ≈ 0.722, 결과는 `Trade{Up}`이고 voters에 0.2 모델은 없다.
  - `split_vote_rests`: 같은 가중치의 Up 1개, Down 1개 → `Rest(LowShare{share: 0.5})`.
- [ ] **Step 2–4:** FAIL → 구현 → PASS.
- [ ] **Step 5: 커밋** `feat(stock): 상위 모델 가중 투표 추가`

---

### Task 5: 기본 트레이딩 방식

**Files:**
- Modify: `src-tauri/src/strategy.rs`

**Interfaces:**
- Produces:
  - `struct Bar { time: NaiveTime, open: f64, high: f64, low: f64, close: f64, volume: u64 }` (Serialize/Deserialize, 분봉 저장에도 쓴다)
  - `struct BarContext { holding: bool, day_open: f64, entry_start: NaiveTime }`
  - `enum Signal { Enter, Exit, Hold }`
  - `trait Strategy: Send { fn on_bar(&mut self, bar: &Bar, ctx: &BarContext) -> Signal; }`
  - `fn build_strategy(kind: &StrategyKind) -> Box<dyn Strategy>`
  - OpenEntry: `bar.time >= entry_start`이고 보유 중이 아니며 **오늘 아직 진입한 적이 없으면** Enter. 그 외에는 Hold. 청산은 위험 관리와 강제 정리에 맡긴다.
  - RangeRevert: 보유 중이 아니고 `close <= day_open × (1 − band_pct/100)`이면 Enter. 보유 중이고 `close >= day_open`이면 Exit. 진입 시작 전에는 Hold.

- [ ] **Step 1: 실패 테스트**
  - `open_entry_enters_once`: 09:04는 Hold, 09:05는 Enter. 진입 후 보유 해제(손절 가정) 뒤 09:30 → Hold(재진입 없음).
  - `range_revert_round_trip`: day_open 10000, band 0.3. 09:10 close 9970 → Enter. 보유 상태에서 9990 → Hold. 10000 → Exit.
- [ ] **Step 2–4:** FAIL → 구현 → PASS.
- [ ] **Step 5: 커밋** `feat(stock): 기본 트레이딩 방식 추가`

---

### Task 6: 위험 관리

**Files:**
- Create: `src-tauri/src/risk.rs`

**Interfaces:**
- Consumes: `Regime`, `RiskSettings`, `Times`(파싱된 형태)
- Produces:
  - `struct DayTimes { entry_start, invalidation_until, force_close: NaiveTime }`, `DayTimes::from(&Times) -> anyhow::Result<Self>`
  - `struct Holding { entry_price: f64, qty: u64 }`
  - `struct RiskInput<'a> { now: NaiveTime, regime: Regime, holding: Option<&'a Holding>, last_price: f64, realized_pnl: f64, daily_budget: f64, index_open: f64, index_last: f64 }`
  - `enum ExitReason { PerTradeStop, DailyLossLimit, Invalidated, ForceClose, UserStop }` (Serialize)
  - `enum RiskVerdict { Ok, ExitPosition(ExitReason), EndDay(ExitReason) }`
  - `fn evaluate(i: &RiskInput, s: &RiskSettings, t: &DayTimes) -> RiskVerdict`. 우선순위는 ForceClose(`now >= force_close`) → DailyLossLimit(실현 + 미실현 ≤ −daily_loss_pct% × budget) → Invalidated(`now <= invalidation_until`에서 index 변화율이 Up이면 ≤ −0.7, Down이면 ≥ +0.7, Sideways면 |변화율| ≥ 1.0) → PerTradeStop(`last <= entry × (1 − stop%)`이면 ExitPosition) 순이다.
  - `fn monthly_halt(baseline_krw: f64, current_krw: f64, s: &RiskSettings) -> bool`: `current <= baseline × (1 − monthly_loss_pct/100)`.

- [ ] **Step 1: 실패 테스트**
  - `per_trade_stop_triggers_at_threshold`: entry 10000, last 9850 → `ExitPosition(PerTradeStop)`. last 9851 → `Ok`.
  - `invalidation_depends_on_regime`: index 1000 → 993 (−0.7%), 09:40. Up이면 `EndDay(Invalidated)`, Sideways면 `Ok`(±1.0 미달). 10:01에는 Up이어도 `Ok`.
  - `force_close_wins`: 15:15에 손실이 한도를 넘었어도 `EndDay(ForceClose)`.
  - `monthly_halt_threshold`: baseline 10,000,000, current 9,200,000 → true. 9,200,001 → false.
- [ ] **Step 2–4:** FAIL → 구현 → PASS.
- [ ] **Step 5: 커밋** `feat(stock): 손절 3겹과 월 누적 정지 추가`

---

### Task 7: Broker trait

**Files:**
- Create: `src-tauri/src/broker.rs`

**Interfaces:**
- Produces:
  - `enum Side { Buy, Sell }`
  - `struct Fill { side: Side, code: String, qty: u64, price: f64, time: NaiveTime }`
  - `struct Position { code: String, qty: u64, avg_price: f64 }`
  - ```rust
    pub trait Broker: Send + Sync {
        async fn is_trading_day(&self, date: NaiveDate) -> anyhow::Result<bool>;
        async fn minute_bars(&self, code: &str) -> anyhow::Result<Vec<Bar>>;       // 당일 09:00~현재
        async fn index_minute_bars(&self) -> anyhow::Result<Vec<Bar>>;             // KOSPI200 지수 당일
        async fn market_buy(&self, code: &str, qty: u64) -> anyhow::Result<String>; // 주문번호
        async fn market_sell(&self, code: &str, qty: u64) -> anyhow::Result<String>;
        async fn positions(&self) -> anyhow::Result<Vec<Position>>;
        async fn account_value_krw(&self) -> anyhow::Result<f64>;                  // 예수금 + 평가액
        async fn today_fills(&self) -> anyhow::Result<Vec<Fill>>;
    }
    ```
    `async fn in trait`를 쓰고 제네릭으로만 사용한다(`dyn` 금지).
  - 테스트용 `FakeBroker`(`#[cfg(test)]`): 미리 넣은 분봉을 반환하고, 주문은 즉시 마지막 close로 체결한다. 실패를 주입할 수 있게 `fail_next_sells: AtomicU32` 필드를 둔다.

이 Task는 trait와 공용 타입만 만든다. 테스트는 Task 8과 Task 10에서 사용하면서 검증한다. 별도 커밋 없이 Task 8에 포함해도 된다.

---

### Task 8: DaySession (하루 상태 기계)

**Files:**
- Create: `src-tauri/src/session.rs`

**Interfaces:**
- Consumes: `Decision`, `Instrument`, `Bar`, `build_strategy`, `risk::*`, `Fill`
- Produces:
  - `struct DayPlan { date: NaiveDate, decision: Decision, instrument: Option<Instrument>, budget_krw: u64 }` (Serialize). `Rest`이면 instrument는 None.
  - `enum Action { Buy { code: String, qty: u64 }, Sell { code: String, qty: u64, reason: Option<ExitReason> } }`
  - `struct DaySession`, 메서드:
    - `new(plan: DayPlan, risk: RiskSettings, times: DayTimes, exit_only: bool) -> Self`
    - `on_bar(&mut self, bar: &Bar, index_open: f64, index_last: f64) -> Vec<Action>`
    - `on_fill(&mut self, fill: &Fill)`
    - `on_order_failed(&mut self, action: &Action)`
    - `user_stop(&mut self) -> Vec<Action>`
    - `adopt_holding(&mut self, code: &str, h: Holding)`: 시작 복구 시 기존 보유분을 넘겨받는다.
    - `ended(&self) -> Option<ExitReason>`
    - `realized_pnl(&self) -> f64`
    - `fills(&self) -> &[Fill]`

규칙:
- `pending` 주문이 있으면 새 Action을 내지 않는다. `on_fill`이나 `on_order_failed`로 해제한다.
- 매 bar마다 `risk::evaluate`를 먼저 호출한다. `EndDay`이면 `ended`를 기록하고 보유분을 전량 Sell한다. 이후 bar에서도 보유가 남아 있으면 다시 Sell한다(Review Focus 2). `ExitPosition`이면 Sell만 한다.
- 위험 판정이 Ok일 때만 strategy를 호출한다. Enter 조건은 `!ended && !exit_only && entries < max_entries_per_day && qty >= 1`이고, `qty = floor((budget + min(realized_pnl, 0)) / close)`다.
- 실현 손익은 **체결가(`Fill.price`) 기준**이다(Review Focus 5).

- [ ] **Step 1: 실패 테스트** (FakeBroker 없이 bar와 fill을 직접 넣는다)
  - `enters_then_force_closes`: OpenEntry, budget 1,000,000, 09:05 close 10000 → `Buy{qty:100}`. fill 후 15:15 bar → `Sell{qty:100, ForceClose}`.
  - `gap_through_stop_uses_fill_price_and_hits_daily_limit`: entry fill 10000×100. 다음 bar close 9700, 손절 Sell 체결가 9700 → realized −30,000. budget 1,000,000의 2%는 20,000이므로 다음 bar에서 `ended == Some(DailyLossLimit)`이고 이후 Enter가 나오지 않는다.
  - `failed_sell_is_retried_next_bar`: 15:15 Sell → `on_order_failed`. 15:16 bar에서 다시 Sell.
  - `exit_only_never_buys`: `exit_only = true`면 09:05에 Action이 없다. `adopt_holding` 후 다음 bar에서 Sell(전날 보유분 정리).
- [ ] **Step 2–4:** FAIL → 구현 → PASS.
- [ ] **Step 5: 커밋** `feat(stock): 하루 매매 세션 엔진 추가`

---

### Task 9: 일지와 컨텍스트 파일

**Files:**
- Create: `src-tauri/src/journal.rs`, `src-tauri/src/context.rs`
- Modify: `apps/stock-daytrader/orca/judgment-prompt.md` 0절과 2절

**Interfaces:**
- Consumes: `Judgment`, `Decision`, `DayPlan`, `Fill`, `ExitReason`, `Regime`, `ScoredDay`, `rolling_scores`, `write_json_atomic`
- Produces:
  - `struct DayRecord { date: NaiveDate, judgments: Vec<Judgment>, plan: DayPlan, fills: Vec<Fill>, exit_reason: Option<ExitReason>, realized_pnl_krw: f64, index_open: Option<f64>, index_close: Option<f64>, actual_regime: Option<Regime>, carryover: bool }`
  - `journal::save_day(dir: &Path, r: &DayRecord) -> Result<()>` → `journal/<date>.json`
  - `journal::load_all(dir: &Path) -> Result<Vec<DayRecord>>` (날짜 오름차순)
  - `journal::to_scored(r: &[DayRecord]) -> Vec<ScoredDay>` (actual_regime이 있는 날만 포함)
  - `context::build(history: &[DayRecord], s: &ContextSettings, window: usize, now: DateTime<FixedOffset>) -> ContextFile`
  - `context::write_latest(dir: &Path, c: &ContextFile) -> Result<()>` → `context/latest.json`
  - `ContextFile { schema_version: 1, generated_at, recent_days: Vec<RecentDay { date, decision_label: String, actual_regime: Option<Regime>, pnl_pct: f64, picks: BTreeMap<String, Regime> }>, history_table: Vec<HistoryRow { date, indicators: Indicators, actual_regime: Regime }>, model_stats: Vec<ModelStat { model_id, accuracy, total, by_regime: BTreeMap<Regime, (u32 /*hits*/, u32 /*total*/)> }> }`
  - history_table의 indicators는 그날 판단 파일 중 첫 번째 유효한 것의 값을 쓴다. 판단 파일이 없는 날은 제외한다.

**"비슷했던 과거 날" 결정:** 오늘 지표는 판단 세션이 조사해야 알 수 있으므로, 앱은 유사일을 직접 계산하지 않는다. 최근 60일의 `history_table`을 주고, 모델이 오늘 지표와 비교해 직접 고르게 한다. (설계 7절 [빌더] 항목에 대한 결정)

- [ ] **Step 1: 실패 테스트**
  - `journal_roundtrip_and_scored`: 3일 저장 → `load_all` 순서 유지. actual_regime이 None인 날은 `to_scored`에서 빠진다.
  - `context_limits_recent_and_history`: 70일 기록 → `recent_days.len() == 10`, `history_table.len() == 60`. model_stats의 by_regime에서 Up의 hits가 기대값과 같다.
- [ ] **Step 2–4:** FAIL → 구현 → PASS.
- [ ] **Step 5:** 프롬프트를 수정한다.
  - 0절 입력: `context/TODAY.json` → `context/latest.json` (`generated_at`이 3일 이상 지났으면 오래된 컨텍스트라고 `reasons`에 적는다).
  - 2절: "비슷했던 과거 날들" 항목을 다음으로 바꾼다. "`history_table`에서 오늘 조사한 지표와 가장 비슷한 날 3–5개를 직접 골라, 그날의 실제 장 유형을 참고한다."
- [ ] **Step 6: 커밋** `feat(stock): 매매 일지와 판단 컨텍스트 파일 추가`

---

### Task 10: KIS 연동 + 런타임 루프

**Files:**
- Create: `src-tauri/src/kis.rs`, `src-tauri/src/runtime.rs`
- Create: `apps/stock-daytrader/launchd/kr.stock-daytrader.plist`
- Test: `src-tauri/tests/fixtures/kis/*.json` (포털 문서의 응답 예시를 저장)

**Interfaces:**
- Consumes: 앞 Task 전부
- Produces:
  - `struct KisClient { mode: TradingMode, app_key, app_secret, account_no: String /* "XXXXXXXX-XX" */, http: reqwest::Client, token: Mutex<Option<Token>> }`, `impl Broker for KisClient`
  - 베이스 URL: 실전 `https://openapi.koreainvestment.com:9443`, 모의 `https://openapivts.koreainvestment.com:29443` (포털에서 재확인)
  - 토큰은 `data_dir/kis_token.json`에 만료 시각과 함께 캐시한다. 발급 빈도 제한이 있으므로 만료 전까지 재사용한다.
  - 자격증명은 keyring 서비스 `stock-daytrader`의 키 `app_key`, `app_secret`, `account_no`에 둔다.
  - 모의 서버 호출 한도(초당 약 1회)에 맞춰 요청 사이 최소 간격을 `KisClient` 안에서 지킨다.
  - `is_trading_day`는 KIS 국내휴장일조회를 쓴다. 이 API가 모의 도메인에서 안 되면 실전 도메인으로 조회하거나, 주말만 판별하고 경고 로그를 남긴다. 어느 쪽이 가능한지 포털에서 확인한다.
  - `runtime::startup_mode(now: NaiveTime, has_carryover: bool, t: &DayTimes, plan_time: NaiveTime) -> StartupMode { Normal, ExitOnly, Idle }`:
    - 계획 시각 전이면 Normal(보유분이 있으면 장 시작 즉시 정리하고 그 뒤 정상 진행)
    - 계획 시각 이후 ~ 강제 정리 전이면 ExitOnly
    - 그 이후는 보유분이 있으면 ExitOnly, 없으면 Idle
  - `runtime::run<B: Broker>(app: AppHandle, broker: B)`: 일일 루프
    1. 시작 시 `positions()`에서 매핑된 4개 코드의 보유분을 찾아 carryover로 표시한다.
    2. **08:50:** 거래일이 아니면 `Rest(NotTradingDay)`. 그 외에는 RuntimeState 확인(halted면 Rest(Halted), 월초면 baseline 기록, `monthly_halt` 검사) → `load_judgments` → `rolling_scores(to_scored(load_all), window)` → `decide` → DayPlan → 알림.
    3. **09:00 ~ 15:15+:** 60초마다 분봉과 지수 분봉을 조회해 새 bar를 `DaySession.on_bar`에 넣고 Action을 실행한다. 다음 틱에 `today_fills()`로 체결을 대조해 `on_fill`을 호출하고, 실패하면 `on_order_failed`를 호출한다. 같은 Sell이 3회 연속 실패하면 알림을 보낸다.
    4. **15:30:** 분봉을 `bars/<date>/<code>.json`과 `bars/<date>/kospi200.json`에 저장하고(계획 2용), 지수 시가·종가로 `actual_regime`을 구한 뒤 `save_day` → `context::write_latest`.
    5. 08:30–15:30에는 `caffeinate -i -w <앱 pid>` 자식 프로세스를 유지하고 15:30에 종료한다.
  - `stop_today()`는 runtime에 채널로 전달된다 → `DaySession.user_stop()`, `RuntimeState.stopped_on = today`.
  - launchd plist: `KeepAlive: { SuccessfulExit: false }`, `ProgramArguments`는 빌드된 앱 바이너리 경로. 설치는 사용자가 수동으로 하고(`launchctl bootstrap gui/$UID …`), 방법은 앱 README에 두 줄로 적는다.

- [ ] **Step 1: 실패 테스트**
  - `startup_mode_cases`: (08:00, false) Normal, (11:00, false) ExitOnly, (16:00, true) ExitOnly, (16:00, false) Idle.
  - `kis_parses_balance_fixture`: 잔고 응답 픽스처 → `Vec<Position>`에 122630, qty 100이 있다. 응답 코드가 실패(`rt_cd != "0"`)인 픽스처는 `Err`이고 메시지에 `msg1`이 포함된다.
  - `runtime_day_with_fake_broker`: FakeBroker로 하루를 재생한다(시간을 주입하는 `run_day(broker, now_iter)` 내부 함수를 둔다). 판단 2개(Up, Up) → 09:05 매수 → 15:15 매도 → `journal/<date>.json`과 `context/latest.json` 생성. FakeBroker의 `is_trading_day`가 false면 주문 0건, journal에 `Rest(NotTradingDay)`, `context/latest.json`이 갱신되지 않는다(Review Focus 4).
- [ ] **Step 2–4:** FAIL → 구현 → PASS.
- [ ] **Step 5: 모의 계좌 연결 확인 (수동):** 설정에 모의 자격증명을 넣고 장중에 앱을 실행한다. 로그에서 토큰 발급, 분봉 조회, 잔고 조회가 성공하는지 확인한다. 주문은 1주 매수 → 즉시 매도 1회로 확인한다.
- [ ] **Step 6: 커밋** `feat(stock): KIS 연동과 일일 런타임 루프 추가`

---

### Task 11: Tauri 명령 + 화면

**Files:**
- Create: `src-tauri/src/commands.rs`, `src/components/Dashboard.tsx`, `src/components/Settings.tsx`, `src/types.ts`
- Modify: `src/App.tsx`, `src-tauri/src/lib.rs`

**Interfaces:**
- Consumes: runtime 상태 공유(`Arc<Mutex<RuntimeView>>`), journal, config
- Produces (Tauri 명령):
  - `get_dashboard() -> DashboardView { mode: TradingMode, total_value_krw: Option<f64>, month_return_pct: Option<f64>, halted: bool, today: Option<TodayView { decision: Decision, instrument: Option<Instrument>, reasons: Vec<String> /* 득표 1위 모델의 근거 3줄 */, status: String, unrealized_pct: Option<f64> }>, days: Vec<DayRow { date, pnl_pct: Option<f64>, label: String, hit: Option<bool>, exit_reason: Option<ExitReason> }> }`
  - `stop_today() -> Result<(), String>`
  - `resume_trading() -> Result<(), String>` (월 정지 해제)
  - `get_settings() / save_settings(settings: Settings)`
  - `save_kis_credentials(app_key, app_secret, account_no: String)`
- 화면은 설계 6.10의 텍스트 스케치를 따른다. 메인에는 총 금액·이번 달, 오늘 계획 카드와 "오늘 중지" 버튼(확인 대화 1회), 일별 수익 목록을 둔다. 설정은 별도 화면으로 토글한다. 이 외의 메뉴는 만들지 않는다.
- 모의/실전 표시는 메인 상단에 항상 보이게 한다. 실전이면 눈에 띄는 색을 쓴다.

- [ ] **Step 1: 실패 테스트** (`commands.rs`의 순수 변환 함수)
  - `dashboard_rows_from_journal`: DayRecord 2개(수익 +4,000/budget 1,000,000, Rest) → `pnl_pct == Some(0.4)`, Rest 행의 label에 "쉼"이 포함되고 `hit == None`.
- [ ] **Step 2–4:** FAIL → 구현 → PASS.
- [ ] **Step 5:** `npm run tauri dev`로 화면을 확인한다. 데이터가 없는 상태에서 빈 화면이 깨지지 않고, 설정 저장 후 재시작해도 값이 유지되는지 확인한다.
- [ ] **Step 6: 커밋** `feat(stock): 대시보드와 설정 화면 추가`

---

### Task 12: 모의투자 5일 운영 준비

**Files:**
- Create: `apps/stock-daytrader/README.md` (실행, 자격증명, launchd 설치, Orca 자동화 등록 요약)

- [ ] **Step 1:** 실제 Orca 자동화 1개를 수동 실행해서 `judgments/<today>/<model>.json`이 생성되고, 앱의 `load_judgments`가 이를 유효 파일로 읽는지 확인한다(앱 로그).
- [ ] **Step 2:** 모의 모드로 1거래일 전체를 무인 운영한다. 확인 항목은 08:50 알림 → 매수 → 15:15 정리 → 15:30 journal/context 생성, 그리고 화면의 일별 수익 행이다.
- [ ] **Step 3:** "오늘 중지" 버튼을 장중에 1회 눌러서 전량 매도와 당일 종료를 확인한다(모의).
- [ ] **Step 4: 커밋** `docs(stock): 모의투자 운영 안내 추가`

---

## 자체 점검 결과

- **설계 대비 누락:** 6.6 백테스트와 기법 조사는 계획 2로 넘겼다(위에 명시). 강함/약함 종목 구분은 하지 않고 장 유형당 종목 1개로 시작한다(설계 6.5가 허용).
- **설계 7절 [빌더] 항목:**
  - 유사일 기준은 모델에게 위임했다(Task 9).
  - 재시도는 다음 틱 재주문, 3회 실패 시 알림으로 정했다(Task 8, 10).
  - 확신도 반영은 기본 off이고 설정으로 켤 수 있다(Task 4).
