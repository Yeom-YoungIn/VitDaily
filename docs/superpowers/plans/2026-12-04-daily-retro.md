# 일일 회고 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 국장 엔진의 하루를 최적 매매, 실제 결과, 규칙 결과, AI 설명으로 회고하는 페이지를 만든다.

**Architecture:**
- `retro.rs`의 순수 함수가 일지(`DayRecord`)와 분봉으로 `Retro`를 계산한다. 계산 결과는 저장하지 않는다.
- AI 설명은 외부 작업이 `retros/<date>/<모델>.json`에 쓰고 앱이 읽는다. 오전 판단과 같은 파일 계약이다.
- 15:30 일지 저장 직후 `context/retro.json`을 써서 외부 AI 작업의 입력으로 준다.

**Tech Stack:** Rust(Tauri 2), React 19 + TS, lightweight-charts(`MinuteChart` 재사용).

**Spec:** `docs/superpowers/specs/2026-12-04-daily-retro-design.md`

## Global Constraints
- 작업 위치: 워크트리 `/Users/duaduddls15/dev/VitDaily/VitDaily-stock-daily-retro`, 앱은 `apps/stock-daytrader`.
- 테스트: `src-tauri`에서 `cargo test --lib`, 화면은 `npm run build`.
- TDD: 실패하는 테스트를 먼저 쓰고 실패를 확인한 뒤 구현한다. 타입 에러로 실패하는 것은 RED가 아니다.
- 커밋하지 않는다. 각 태스크 끝에 변경 파일 목록만 보고한다.
- 회고 계산이나 AI 파일 오류가 매매 루프나 일지 저장을 막으면 안 된다. 실패하면 WARN 이벤트나 로그만 남긴다.
- 국장만 다룬다. 미장 화면에서는 회고 메뉴를 보이지 않거나 빈 상태로 둔다.
- 주석은 한 줄, 한국어.

## Review Focus
- 분봉 파일이 없거나 비어 있는 날: `best`가 None이고 패닉하지 않는다. (Task 1 테스트 `no_bars_no_best`)
- 휴식 판단이라 종목이 없는 날: `code`가 None이고 규칙 결과가 비어 있다. (Task 1 `rest_day_has_no_instrument`)
- 계속 내리기만 한 날: 이익이 나는 매수·매도 쌍이 없으므로 `best`가 None이다. (Task 1 `falling_day_has_no_best`)
- 형식이 틀린 AI 파일: 건너뛰고 나머지만 보여 준다. (Task 2 `load_notes_skips_invalid_and_keeps_latest`)
- 오늘 장중 조회: 저장 전이라도 메모리의 `day_record`로 계산한다. (Task 2 명령 구현, `get_trades`와 같은 방식)

---

### Task 1: 회고 계산 (`retro.rs`)

**Files:** Create `src-tauri/src/retro.rs`, Modify `src-tauri/src/lib.rs`(모듈 등록).

**Interfaces — Produces:**
```rust
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BestTrade { pub buy_time: NaiveTime, pub buy_price: f64, pub sell_time: NaiveTime, pub sell_price: f64, pub return_pct: f64 }
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ActualTrade { pub entry_time: NaiveTime, pub entry_price: f64, pub exit_time: Option<NaiveTime>, pub exit_price: Option<f64>, pub return_pct: Option<f64>, pub exit_reason: Option<String>, pub pnl_krw: f64 }
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RuleResult { pub label: String, pub pnl_krw: f64, pub exit_reason: Option<String> }
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Retro {
    pub date: NaiveDate, pub code: Option<String>, pub name: String, pub regime: Option<Regime>,
    pub bars: Vec<Bar>, pub fills: Vec<Fill>,
    pub best: Option<BestTrade>, pub actual: Option<ActualTrade>,
    /// best.return_pct − actual.return_pct(체결 없으면 best 전체)
    pub missed_pct: Option<f64>,
    pub rules: Vec<RuleResult>,
}
pub fn compute(record: &DayRecord, bars: &[Bar], index: &[Bar], risk: &RiskSettings, times: &Times, fee_rate: f64) -> Retro
```

**동작:**
- 종목과 장세는 `record.plan.instrument`와 `record.plan.decision`(`Decision::Trade{regime,..}`)에서 얻는다. 종목이 없으면 `code`/`regime`을 None, `rules`를 빈 값으로 둔다.
- `best`: 분봉 i < j에서 `high[j]/low[i]`가 최대인 쌍이다. 매수는 i의 low, 매도는 j의 high로 본다. 최댓값이 1 이하이면 None이다. O(n) 한 번 훑기로 구한다(지금까지의 최저 low를 들고 간다).
- `actual`: 이 종목(`record.plan.instrument.code`)의 첫 매수 체결이 진입이고, 그 뒤 마지막 매도 체결이 청산이다. `exit_reason`은 `record.exit_reason`의 한국어 라벨(기존 라벨 함수 재사용)이고, `pnl_krw`는 `record.realized_pnl_krw`다. 매수가 없으면 None이다.
- `rules`:
  1. `"현재 규칙"`: `backtest::simulate_day`에 `DayInput{ regime, instrument, bars, index, budget_krw: record.plan.budget_krw }`를 넣은 결과다.
  2. `"15:15까지 보유"`: 1번 결과의 첫 매수 체결을 그대로 쓰고, `times.force_close`(없으면 설정의 강제 청산 시각 필드) 이하 마지막 봉의 종가에 판 손익이다. 매수와 매도 양쪽에 `fee_rate`를 적용한다. 1번에 매수가 없으면 이 항목은 넣지 않는다.
  - `simulate_day`가 Err이면 `rules`는 빈 값으로 두고 `log::warn!`을 남긴다.

- [ ] RED 테스트(`retro.rs` 안 `#[cfg(test)]`). 봉은 헬퍼 `bar("09:01", o,h,l,c)`로 만든다.
  - `best_buys_low_then_sells_later_high`: low 99(09:02), 그 뒤 high 103(09:05), 그 앞에 high 105(09:01) → buy_price 99, sell_price 103, sell_time 09:05, return_pct ≈ 4.04.
  - `falling_day_has_no_best`: 고가와 저가가 계속 내려가는 봉 → `best == None`.
  - `no_bars_no_best`: 빈 분봉 → best·actual 모두 None, 패닉 없음.
  - `rest_day_has_no_instrument`: `Decision::Rest` 기록 → `code == None`, `rules.is_empty()`.
  - `actual_and_missed_from_fills`: 매수 100(09:20)·매도 102(10:00) 체결, best 4% → `actual.return_pct ≈ 2.0`, `missed_pct ≈ 2.0`.
  - `rules_include_current_and_hold`: 올라가기만 하는 하루 + OpenEntry → `rules[0].label == "현재 규칙"`, `rules[1].label == "15:15까지 보유"`, 보유 손익 > 0.
- [ ] `cargo test --lib retro`가 실패하는 것을 확인한다.
- [ ] 구현한다. `cargo test --lib`이 모두 통과해야 한다.

### Task 2: AI 설명 읽기와 `get_retro` 명령

**Files:** Modify `src-tauri/src/retro.rs`, `src-tauri/src/commands.rs`, `src-tauri/src/lib.rs`(핸들러 등록).

**Interfaces:**
- Consumes: Task 1 `compute`, `Retro`.
- Produces:
```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetroNote { pub model: String, pub written_at: DateTime<FixedOffset>, pub summary: String, pub buy_reason: String, pub sell_reason: String, #[serde(default)] pub suggestions: Vec<String> }
pub fn load_notes(shared_dir: &Path, date: NaiveDate) -> Vec<RetroNote>   // shared_dir/retros/<date>/*.json
#[derive(Serialize)] pub struct RetroView { pub retro: Retro, pub notes: Vec<RetroNote> }
#[tauri::command] pub fn get_retro(market: Market, mode: TradingMode, date: NaiveDate, engines: State<Shared>) -> Result<Option<RetroView>, String>
```

**동작:**
- `load_notes`: 같은 `model`이면 `written_at`이 가장 늦은 것만 남긴다. 파싱에 실패한 파일은 `log::warn!` 후 건너뛴다. 폴더가 없으면 빈 Vec이고, 모델 이름순으로 정렬한다.
- `get_retro`:
  - 기록: `get_trades`처럼 실행 중인 엔진의 `view.day_record`(같은 날짜, 같은 모드)가 있으면 그것을 쓰고, 없으면 `journal::load_day(engine_dir, date)`를 쓴다. 둘 다 없으면 `Ok(None)`이다.
  - 분봉: `engine_dir/bars/<date>/<code>.json`과 `kospi200.json`을 `storage::read_json`으로 읽는다. 파일이 없으면 빈 Vec이다.
  - `name`: 설정 매핑의 종목명으로 채운다.
  - `notes`: `load_notes(&data_dir(), date)`로 읽는다.
- [ ] RED: `load_notes_skips_invalid_and_keeps_latest`. 임시 폴더에 같은 모델 파일 2개(written_at 10:00, 16:00), 다른 모델 1개, 깨진 JSON 1개를 둔다 → 2개가 나오고, 같은 모델은 16:00 것이 남는다.
- [ ] 실패를 확인한 뒤 구현한다. `cargo test --lib`이 통과해야 한다.

### Task 3: 15:30 AI 입력 파일과 외부 작업 안내

**Files:** Modify `src-tauri/src/context.rs`, `src-tauri/src/runtime.rs`(약 1605행 `ContextWrite::Latest` 블록), Create `docs/stock-daytrader/retro-agent-prompt.md`.

**Interfaces:**
- Consumes: Task 1 `compute`.
- Produces:
```rust
#[derive(Serialize)] pub struct RetroContext { pub retro: Retro, pub index_bars: Vec<Bar>, pub judgments: Vec<Judgment>, pub midday_judgments: Vec<Judgment>, pub written_at: DateTime<FixedOffset> }
pub fn write_retro(dir: &Path, c: &RetroContext) -> anyhow::Result<()>  // dir/context/retro.json, write_latest와 같은 원자적 쓰기
```

**동작:**
- 15:30 `may_write(ContextWrite::Latest)`가 참일 때 `write_latest` 다음에 쓴다. 같은 게이트를 쓰므로 컨텍스트를 쓰는 엔진 하나만 쓴다.
- 입력은 합쳐 저장한 `record`, 엔진 dir의 그날 분봉, 설정의 risk·times·fee_rate다.
- 실패하면 `record_event(Level::Warn, "Storage", "회고 입력 저장 실패", ..)`만 남기고 아래 흐름(`update_view` 등)을 그대로 진행한다.
- 안내 문서에 담을 것:
  - 외부 AI 작업이 `context/retro.json`을 읽고 `retros/<date>/<모델>.json`에 `RetroNote` 형식(필드와 예시 JSON)으로 쓰라는 프롬프트 예시
  - 권장 실행 시각 16:00
- [ ] RED: runtime 테스트 `retro_context_written_at_close`. 기존 15:30 `latest.json` 테스트를 찾아 같은 하네스로 작성한다 → `context/retro.json`이 생기고 `retro.date`가 오늘이다.
- [ ] 실패를 확인한 뒤 구현한다. `cargo test --lib`이 통과해야 한다.

### Task 4: 회고 화면

**Files:** Modify `src/types.ts`, `src/api.ts`, mock API(`src/mocks/` 안의 기존 mockApi 파일), `src/components/layout/navigation.ts`, `src/App.tsx`. Create `src/pages/Retro.tsx`(스타일은 기존 `screens.css`·`dashboard.css` 클래스를 재사용하고, 꼭 필요할 때만 추가한다).

**Interfaces:**
- Consumes: Task 2 `get_retro`. 명령 인자는 `{ market, mode, date: "YYYY-MM-DD" }`이고 결과는 `RetroView | null`이다.
- Produces: TS 타입 `Retro`, `BestTrade`, `ActualTrade`, `RuleResult`, `RetroNote`, `RetroView`(Rust 필드명 그대로). `api.getRetro(market, mode, date)`.

**동작:**
- `pages`에 `{ id: "retro", label: "일일 회고", title: "일일 회고", description: "하루의 최적 매매와 실제 매매, 규칙 결과를 돌아봐요." }`를 판단 적중률 다음에 넣는다.
- 날짜: 기본은 오늘(KST)이고, 이전·다음 날 이동은 기존 `shiftDate`·`kstDate`를 쓴다. 다음 날은 오늘을 넘지 않는다.
- 요약 카드(`StatCard`): 최적 수익률, 실제 수익률(손익), 놓친 수익.
- 그래프: `MinuteChart`에 `ChartView`를 만들어 넘긴다.
  - `lines`: `[{label:"최적 매수", price: best.buy_price}, {label:"최적 매도", price: best.sell_price}]`
  - `fills`: `retro.fills`, `updated_at`: 마지막 봉 시각
- 규칙 결과 표: 이름, 손익, 청산 사유.
- AI 설명: 모델별 카드(요약, 매수 이유, 매도 이유, 제안 목록). 없으면 "아직 AI 회고가 없습니다. 장 마감 후 외부 작업이 작성합니다."를 보여 준다.
- `null`이거나 `code`가 없으면 빈 상태 문구를 보여 준다("이 날은 거래 기록이 없습니다" 또는 "이 날은 쉬는 판단이었습니다").
- 미장(`market !== "KR"`)이면 "국장만 지원합니다" 빈 상태를 보여 준다.
- mock: 예시 `RetroView` 하루치(노트 2개).
- [ ] `npm run build`가 통과해야 한다.
- [ ] mock 모드(`isMock`) 개발 서버에서 회고 페이지가 그래프, 표, 노트와 함께 렌더링되는지 스크린샷으로 확인한다. 라이트와 다크 둘 다 본다.
