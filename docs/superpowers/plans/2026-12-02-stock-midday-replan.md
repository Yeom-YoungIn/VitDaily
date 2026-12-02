# 장중 재판단 + 모의 거래 재개 구현 계획

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 매 거래일 12:50에 정오 판단으로 오후 계획을 다시 세우고(장 유형이 바뀌면 갈아타기), 모의 모드에서는 "거래 재개" 버튼으로 같은 재계획을 수동 실행할 수 있게 한다. KIS 호출 한도 초과(EGW00215)로 하루를 통째로 쉬는 문제도 함께 고친다.

**Architecture:** 순수 엔진 `DaySession`에 `replan`을 추가해 하루 한도·체결·이월을 이어 가면서 계획만 교체한다. 런타임은 12:00에 정오 상황 파일을 쓰고, 12:50에 정오 판단을 투표해 `replan`을 호출한다. 수동 버튼은 같은 경로를 Tauri 명령 → 런타임 채널로 부른다.

**Tech Stack:** 기존과 동일 (Tauri 2, Rust, React + Tailwind)

**Spec:** `docs/superpowers/specs/2026-12-02-stock-midday-replan-design.md` (상위: `docs/superpowers/specs/2026-12-01-stock-daytrading-design.md`)

**작업 위치:** 워크트리 `/Users/duaduddls15/dev/VitDaily/VitDaily-stock-midday-replan`, 브랜치 `feat/stock-midday-replan`. 메인 체크아웃(`/Users/duaduddls15/dev/VitDaily/VitDaily`)은 장중 모의 운영 중이므로 **절대 수정하지 않는다.**

## Global Constraints

- 커밋은 브랜치 `feat/stock-midday-replan`에만, Task마다 한다(사용자 승인). Conventional Commits, type 영어, 제목 한국어, scope `stock`, 끝에 `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- 새 시각·튜닝값은 `Settings`에 `#[serde(default)]`로 추가한다(기존 settings.json이 그대로 로드돼야 함). 기본값: `times.midday_context` "12:00", `times.midday_deadline` "12:45", `times.midday_plan` "12:50", `kis_rate_limit_retries` 3, `kis_rate_limit_backoff_ms` 1500.
- 하루 한도(일일 손실 -2%, 진입 3회)는 오전·오후·수동 재개 합산. 어떤 경로로도 초기화하지 않는다.
- `DailyLossLimit`으로 종료된 날은 어떤 재계획·재개도 거부한다.
- 정오 판단은 `judgments/<날짜>/midday/<model-id>.json`, 오전 파일·오전 채점과 섞지 않는다.
- 세션(`session.rs`)은 순수 유지: I/O·시계 없음.
- 실패는 조용히 넘기지 않는다(로그 + 알림). 애매하면 오전 계획 유지 또는 쉼.
- 테스트: 동작마다 정상 1 + 대표 실패 1, 실패를 눈으로 확인한 뒤 구현. 전체 `cargo test` 경고 없음, `npm run build` 통과.

## Review Focus

1. **12:50 갈아타기 매도가 실패/부분 체결** → 새 진입 없이 남은 수량 재매도, 기존 재시도·알림 규칙 적용. (Task 2 테스트)
2. **정오 판단이 일부만 오거나 전부 늦음(12:45 이후)** → 유효분만 투표, 0개면 오전 계획 유지. (Task 4 테스트)
3. **오전에 진입 3회를 다 쓴 날 오후 계획이 바뀜** → 보유분 매도는 하되 새 진입 없음. (Task 2 테스트)
4. **사용자 중지·월 정지·늦은 시작·일일 손실 한도 종료일** → 정오 자동 재계획 없음. (Task 4 테스트)
5. **실전 모드에서 거래 재개 명령 호출** → 에러 반환, 상태 변화 없음. (Task 5 테스트)

---

### Task 1: KIS 호출 한도 초과(EGW00215) 처리

**Files:** Modify `apps/stock-daytrader/src-tauri/src/kis.rs`, `config.rs`

**배경:** 2026-12-02 13:10, 잔고→평가액 연속 조회가 `HTTP 500 {"rt_cd":"1","msg_cd":"EGW00215","msg1":"원장에서 허용 가능한 초당 거래건수를 초과하였습니다."}`로 실패해 하루 전체가 DataError로 쉬었다. 현재 non-2xx는 "결과 모름"으로 분류돼 주문이었다면 그날 진입이 막힌다.

**Interfaces:**
- Produces: 조회(GET) 요청은 응답의 `msg_cd == "EGW00215"`이면 `kis_rate_limit_backoff_ms` 쉬고 최대 `kis_rate_limit_retries`회 재시도. 주문(POST)은 재시도하지 않고 `EGW00215`를 **`Rejected`**(확정 거부)로 분류한다(게이트웨이가 받지 않은 주문이므로 다음 틱에 다시 낼 수 있음). 그 외 non-2xx는 기존대로 "결과 모름".
- `KisClient` 생성 시 두 설정값을 받는다(`from_keyring` 시그니처에 추가, `lib.rs` 호출부 수정).

- [ ] Step 1: 실패 테스트 — `rate_limit_body_is_rejected_for_orders`: HTTP 500 + EGW00215 본문을 주문 응답 분류 함수에 넣으면 `Rejected`. 같은 HTTP 500에 다른 msg_cd면 기존대로 "결과 모름". `rate_limit_get_retries_then_errs`: 재시도 판정 함수가 EGW00215에는 true, 다른 코드에는 false (네트워크 없이 분류 함수 단위로 테스트).
- [ ] Step 2: 실행해 FAIL 확인. Step 3: 구현. Step 4: PASS + 전체 테스트.
- [ ] Step 5: 커밋 `fix(stock): KIS 초당 호출 한도 초과 재시도와 주문 거부 분류`

---

### Task 2: DaySession 재계획

**Files:** Modify `session.rs`, `risk.rs`

**Interfaces:**
- Consumes: `DayPlan`, `build_strategy`, `ExitReason`
- Produces:
  - `ExitReason::Replan` (serde 유지)
  - `DaySession::replan(&mut self, plan: DayPlan, now: NaiveTime) -> Result<Vec<Action>, ReplanRefusal>`
  - `pub enum ReplanRefusal { DailyLossLimit, SameRegime }` (Serialize)
  - 규칙:
    - `ended == Some(DailyLossLimit)` → `Err(DailyLossLimit)`, 상태 불변.
    - 새 계획의 결정 장 유형이 현재와 같고 세션이 종료 상태가 아니면 → `Err(SameRegime)`, 상태 불변(전략·기준가 유지).
    - 그 외: 계획 교체, `ended` 해제, 판단 틀림 감지 비활성(오후), 전략 인스턴스 새로 생성, 진입 시작 = `now`, **새 기준가 = replan 이후 첫 분봉의 시가**.
    - 현재 보유 종목이 새 계획 종목과 다르면 반환값에 `Sell{reason: Replan}`, 매도 완료 전에는 진입하지 않음.
    - 실현 손익·진입 횟수·체결·이월은 유지.
- [ ] Step 1: 실패 테스트
  - `replan_switches_after_selling_old_holding`: 오전 Sideways로 069500 100주 보유 → Down(252670 OpenEntry) replan 13:00 → `Sell{069500,100,Replan}`; 체결 후 13:01 봉에서 `Buy{252670,..}`.
  - `replan_refused_after_daily_loss_limit`: DailyLossLimit 종료 후 replan → `Err(DailyLossLimit)`.
  - `replan_same_regime_keeps_strategy`: 같은 장 유형 → `Err(SameRegime)`, 이후 동작 불변.
  - `replan_resumes_invalidated_day_with_new_base`: Invalidated 종료 상태 → replan Ok, 첫 분봉 시가 10,000 기준 RangeRevert가 9,970에서 Buy.
  - `replan_keeps_entry_count`: 오전 진입 3회 소진 후 다른 장 유형 replan → 보유분 Sell은 나오지만 이후 Buy 없음.
- [ ] Step 2–4: FAIL → 구현 → PASS.
- [ ] Step 5: 커밋 `feat(stock): 하루 세션 장중 재계획`

---

### Task 3: 정오 상황 파일 + 정오 판단 로드 + 설정

**Files:** Modify `config.rs`, `judgment.rs`, `context.rs`

**Interfaces:**
- Produces:
  - `Times`에 `midday_context`, `midday_deadline`, `midday_plan` (serde default 위 값)
  - `judgment::load_midday_judgments(dir: &Path, date: NaiveDate, deadline: DateTime<FixedOffset>) -> Vec<Judgment>` — `judgments/<date>/midday/`를 기존 `load_judgments`와 같은 규칙(유효성·마감·중복 제거)으로 읽는다. 공통 로직은 내부 함수로 공유.
  - `context::MiddayContext { schema_version: 1, date, generated_at, morning: MorningSummary { decision_label: String, judgments: Vec<Judgment> }, position: Option<PositionView { code, qty, avg_price, unrealized_pct: Option<f64> }>, fills: Vec<Fill>, realized_pnl_krw: f64, entries_used: u32, ended: Option<ExitReason>, market_now: MarketNow { index: Option<f64>, index_vs_open_pct: Option<f64>, instrument_code: Option<String>, instrument_price: Option<f64>, instrument_vs_open_pct: Option<f64> } }`
  - `context::write_midday(dir: &Path, c: &MiddayContext) -> anyhow::Result<()>` → `context/midday.json` (원자적 쓰기)
- [ ] Step 1: 실패 테스트 — `midday_judgments_load_from_subdir_with_deadline` (12:44 유효, 12:46 제외, 오전 폴더 파일 미포함); `settings_without_midday_fields_load_defaults` (기존 JSON에 새 필드 없어도 로드, 기본 "12:50"); `midday_context_roundtrip`.
- [ ] Step 2–4: FAIL → 구현 → PASS.
- [ ] Step 5: 커밋 `feat(stock): 정오 판단 로드와 정오 상황 파일`

---

### Task 4: 런타임 정오 흐름 + 일지·채점 + 사유 표시

**Files:** Modify `runtime.rs`, `journal.rs`, `context.rs`, `scoring.rs`(필요 시)

**Interfaces:**
- Consumes: Task 2 `replan`, Task 3 로더·상황 파일, 기존 `decide`, `rolling_scores`
- Produces:
  - `DayRecord`에 `#[serde(default)]`로 추가: `midday_judgments: Vec<Judgment>`, `midday_outcome: Option<MiddayOutcome>`, `midday_index: Option<f64>`, `midday_actual_regime: Option<Regime>`, `manual_resumes: Vec<NaiveTime>`
  - `pub enum MiddayOutcome { Applied { decision: Decision }, KeptMorning { reason: String }, Refused { reason: String }, Skipped { reason: String } }` (Serialize/Deserialize)
  - `journal::to_scored_midday(r: &[DayRecord]) -> Vec<ScoredDay>` (midday_actual_regime 있는 날, picks = midday_judgments)
  - `pub fn midday_eligible(ended: Option<ExitReason>, morning: &Decision, startup: StartupMode, halted: bool, stopped_by_user: bool) -> Result<(), String>` — 설계 4.4의 6~8항: ExitOnly/halted/UserStop/DailyLossLimit 거부, 오전 Rest는 `NoJudgments`·`LowShare`만 허용.
  - 런타임 틱 추가:
    - `midday_context` 시각 첫 틱: 정오 상황 파일 작성(적격일 때만).
    - `midday_plan` 시각 첫 틱: `midday_index` 저장(최신 지수값, 없거나 ≤0이면 None) → 적격성 검사 → 정오 판단 로드(마감 `midday_deadline`) → 0개면 `KeptMorning` → `decide`(정오 순위: `rolling_scores(to_scored_midday(..))`) → Rest면 `KeptMorning` → Trade면 새 `DayPlan`으로 `replan` → 결과를 `MiddayOutcome`으로 기록, 알림 "오후 계획: …".
  - 15:30 기록: `midday_actual_regime = actual_regime(midday_index, index_close, threshold)`.
  - `context::build`의 `model_stats`에 정오 적중률(`midday_accuracy: Option<f64>`, `midday_total: u32`) 추가.
  - 상태 문구 한국어화: 대기/보유 중/쉼/종료(판단 틀림·일일 손실 한도·손절·강제 정리·사용자 중지·이월·재계획)/갈아타는 중.
  - 판단 틀림 종료 시 `log::warn` + 알림: "판단 틀림으로 오늘 거래 종료: 지수 시가 X → 현재 Y (Z%)".
  - RangeRevert 기준가가 정해질 때 로그: "기준가 X → 매수 기준 Y / 매도 기준 X".
- [ ] Step 1: 실패 테스트(FakeBroker, 주입 시계)
  - `midday_switches_regime_and_records` (오전 Sideways 보유 → 정오 Down 3/3 → 매도 후 252670 매수, record.midday_outcome = Applied)
  - `midday_keeps_morning_when_no_valid_judgments` (정오 파일 0개 → KeptMorning, 주문 없음)
  - `midday_skipped_after_user_stop` (UserStop → Skipped, 주문 없음)
  - `midday_resumes_invalidated_day` (오전 Invalidated → 정오 Trade → 진입)
  - `midday_eligibility_rules` (위 함수 단위: ExitOnly/halted/DailyLossLimit/NotTradingDay 거부, LowShare 허용)
- [ ] Step 2–4: FAIL → 구현 → PASS.
- [ ] Step 5: 커밋 `feat(stock): 정오 재판단으로 오후 계획 적용`

---

### Task 5: 모의 전용 거래 재개 버튼 + 화면

**Files:** Modify `commands.rs`, `runtime.rs`(채널), `lib.rs`, `src/components/Dashboard.tsx`, `src/types.ts`

**Interfaces:**
- Produces:
  - `RuntimeHandle`에 재개 요청 채널 추가(`resume: mpsc::UnboundedSender<oneshot::Sender<Result<String, String>>>` 또는 동등한 요청/응답). 런타임이 처리: 최근 판단 세트 선택(유효 정오 판단 ≥1이면 정오+정오 순위, 아니면 오전+오전 순위) → `decide` → Rest면 Err(사유) → `replan` → Err면 사유 → Ok면 `manual_resumes`에 시각 추가, 알림.
  - Tauri 명령 `resume_trading_now() -> Result<String, String>`: **실전 모드면 즉시 Err("실전 모드에서는 사용할 수 없습니다")**. 15:15 이후, 월 정지, 진입 3회 소진이면 Err(사유).
  - `TodayView`에 `afternoon: Option<String>`(오후 계획 요약), `can_resume: bool`, `resume_block: Option<String>` 추가.
  - 대시보드: 오늘 계획 카드에 "오후: …" 줄, `can_resume`이면 "거래 재개" 버튼(확인 창 1회), 불가 사유가 있으면 비활성 버튼 + 사유 텍스트. 모의가 아니면 버튼 미표시.
- [ ] Step 1: 실패 테스트 — `resume_refused_in_live_mode` (실전 → Err, 런타임 채널 미호출); `resume_uses_midday_set_when_present` (정오 유효분 있으면 정오로 투표: 런타임 단위 테스트); `can_resume_flags` (종료/쉼 + 모의 + 15:15 전 → true; 진입 3회 소진 → false + 사유).
- [ ] Step 2–4: FAIL → 구현 → PASS. `npm run build` 통과.
- [ ] Step 5: 커밋 `feat(stock): 모의 전용 거래 재개 버튼과 오후 계획 표시`

---

### Task 6: 정오 프롬프트 + README

**Files:** Create `apps/stock-daytrader/orca/midday-prompt.md`; Modify `apps/stock-daytrader/README.md`

- [ ] `midday-prompt.md`: `judgment-prompt.md`를 바탕으로 작성한다. 차이점:
  - 출력 경로 `judgments/TODAY/midday/MODEL_ID.json`
  - 입력 `context/midday.json` + `context/latest.json`
  - 판단 대상 = "지금(12:50) KOSPI200 대비 종가" ±0.5%
  - 보유분이 있으면 그 오후 전망을 근거에 포함한다.
  - 같은 규칙: 독립 판단, null 규칙, 원자적 쓰기, **시각과 무관하게 항상 쓰기**, 조사 15분 이내
  - 권장 Orca 설정: 평일 12:20, 새로운 실행, 새 세션. `MODEL_ID`는 오전과 동일.
- [ ] README: 정오 자동화 등록 방법, 거래 재개 버튼(모의 전용), 새 설정값, EGW00215 확인 완료를 "미검증 가정"에서 이동.
- [ ] 커밋 `docs(stock): 정오 판단 프롬프트와 운영 안내`
