# 모의·실전 동시 운영 + 대시보드 재디자인 구현 계획

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 한 앱에서 모의·실전 엔진을 독립 실행하고(탭으로 전환), 화면을 첨부 디자인 5장(대시보드 PC/모바일, 거래 내역, 보유 종목, 시스템 로그) 그대로 다시 만든다.

**Architecture:** 백엔드는 모드별 데이터 폴더(`paper/`, `live/`)와 `EngineManager`가 관리하는 모드별 런타임 태스크로 나눈다. 판단 파일과 컨텍스트는 공유한다. 프런트엔드는 공통 레이아웃(사이드바/헤더/탭)과 화면 4개를 컴포넌트로 나누고, 모든 Tauri 호출을 하나의 API 모듈로 감싼다. Tauri 밖(브라우저 dev)에서는 Mock으로 동작한다.

**Tech Stack:** Tauri 2, Rust, React 19 + TypeScript + Tailwind 4, Pretendard(npm 패키지로 번들), 차트는 SVG 직접 구현(의존성 추가 없음)

**Spec:** `docs/superpowers/specs/2026-12-02-stock-dual-engine-redesign-design.md` (디자인: `docs/superpowers/specs/assets/2026-12-02-dashboard/*.png`)

**작업 위치:** 워크트리 `/Users/duaduddls15/dev/VitDaily/VitDaily-stock-midday-replan`, 브랜치 `feat/stock-midday-replan`(정오 재판단 작업에 이어서). 메인 체크아웃은 장중 운영 중이므로 수정 금지.

## Global Constraints

- 커밋은 브랜치에 Task마다 한다(사용자 승인). scope `stock`, 제목 한국어, `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- **디자인을 임의로 재해석하지 않는다.** 레이아웃, 정보 배치, 카드 비율은 이미지 그대로. 단, 메뉴는 대시보드·거래 내역·보유 종목·시스템 로그 4개(전략 관리·설정 메뉴 제거), 설정은 헤더 우측 톱니바퀴.
- 디자인 토큰: Font Pretendard / Background #F2F4F6 / Card #FFFFFF / Primary #3182F6 / Text #191F28 / Secondary #6B7684 / 수익·매수 #F04452 / 손실·매도 #3182F6 / Card radius 20~24px / Button radius 12px / Card padding 24px / Card gap 16px. 테두리·그림자·그라데이션 지양.
- 엔진 독립: 한 엔진의 중지·한도·월 정지가 다른 엔진에 영향 없음. 탭은 보기만 바꾼다.
- 실전 엔진: 켤 때 확인 모달. 앱 재시작 시 `live.enabled`면 자동 재시작 + 알림 "[실전] 앱 재시작으로 실전 엔진이 다시 켜졌습니다".
- 수동 재개는 모의 전용(실전 탭에서 숨김). 거래 중지는 현재 탭 엔진의 오늘 중지(실전은 확인 모달).
- 설정 변경: 엔진 켜기·끄기는 즉시, 나머지는 다음 거래일 계획부터(화면에 표시).
- 로그·알림 접두어 `[모의]`/`[실전]`.
- 실제 데이터가 있는 칸은 실제 데이터, 없는 칸만 `src/mocks/`의 Mock + 화면에 "예시" 표기.
- 설정 파일 하위 호환: 새 필드는 `#[serde(default)]`, 기존 `mode`/`daily_budget_krw`는 로드 시 `engines.paper`로 이전.
- 테스트: 백엔드 로직은 정상 1 + 실패 1(RED 확인 후 구현), 전체 `cargo test` 경고 없음. 프런트는 `npm run build` 통과 + 브라우저 dev(Mock)로 이미지와 대조.

## Review Focus

1. **데이터 이전 중 실패/중단** → 원본 보존(백업 먼저), 엔진 미시작 + 알림, 재실행 시 이어서/재시도. (Task 1 테스트)
2. **실전 키 미등록·연결 실패** → 실전 엔진만 미시작, 모의는 정상, 실전 탭 "키 미등록/연결 실패" 표시. (Task 2 테스트)
3. **장중 엔진 끄기에서 정리 매도 실패** → "정리 중" 유지, 재시도·알림, 태스크 조기 종료 금지. (Task 2 테스트)
4. **두 엔진 동시 실행 시 컨텍스트 파일 경쟁** → 기준 엔진 하나만 씀. (Task 2 테스트)
5. **모바일 폭(390px)에서 카드·표 넘침** → 가로 스크롤은 표 내부에서만, 페이지 가로 스크롤 없음. (Task 5~9 확인)

---

### Task 1: 모드별 데이터 폴더·설정·키체인 이전

**Files:** Modify `storage.rs`, `config.rs`, `kis.rs`, `commands.rs`(키 저장), `lib.rs`; Create `migrate.rs`

**Interfaces:**
- Produces:
  - `storage::engine_dir(mode: TradingMode) -> PathBuf` → `data_dir()/paper` | `data_dir()/live`
  - `config::EngineSettings { enabled: bool, daily_budget_krw: u64 }`, `Settings.engines: Engines { paper: EngineSettings, live: EngineSettings }`(기본 paper enabled true, live false), `Settings.fee_rate: f64`(기본 0.00015), `Instrument.name: String`(기본 매핑 122630 "KODEX 레버리지", 252670 "KODEX 200선물인버스2X", 069500 "KODEX 200"; serde default "")
  - 로드 시 이전: 기존 최상위 `mode`/`daily_budget_krw`가 있고 `engines`가 없으면 `engines.paper.daily_budget_krw = daily_budget_krw`, `engines.live.enabled = (mode == Live)`.
  - `migrate::run(dir: &Path, today: NaiveDate) -> anyhow::Result<MigrationOutcome>`: 루트의 `state.json`, `journal/`, `bars/`, `kis_token.json`이 있고 `paper/`가 없으면 → `backup-<today>/`로 복사 → `paper/`로 이동. 이미 이전됐으면 `AlreadyDone`. 실패 시 원본 그대로 두고 Err.
  - 키체인: `kis::key_name(mode, field) -> String` → `"paper/app_key"` 등. 이전: 기존 `app_key/app_secret/account_no`가 있고 `paper/...`가 없으면 복사 후 원본 삭제. `KisClient::from_keyring(mode, ..)`는 모드별 키를 읽는다. `save_kis_credentials(mode, ...)`.
- [ ] Step 1: 실패 테스트 — `migrate_moves_root_data_to_paper_with_backup`, `migrate_is_idempotent`, `migrate_failure_keeps_originals`(쓰기 금지 폴더 등으로 실패 유도), `legacy_settings_migrate_into_engines`, `instrument_names_default`.
- [ ] Step 2–4: FAIL → 구현 → PASS.
- [ ] Step 5: 커밋 `feat(stock): 모드별 데이터 폴더·설정·키 이전`

### Task 2: EngineManager — 모드별 런타임 동시 실행

**Files:** Create `engine.rs`; Modify `runtime.rs`, `lib.rs`, `commands.rs`

**Interfaces:**
- Consumes: Task 1
- Produces:
  - `runtime::run`이 `dir: PathBuf`(엔진 폴더)와 `shared_dir: PathBuf`(판단·컨텍스트)를 받는다. 판단 로드·컨텍스트 쓰기는 `shared_dir`, 나머지는 `dir`.
  - `engine::EngineManager { handles: HashMap<TradingMode, EngineHandle> }`, `EngineHandle { view: Arc<Mutex<RuntimeView>>, requests: mpsc::UnboundedSender<Request>, status: EngineStatus }`, `enum EngineStatus { Off, Starting, Running, Stopping, Failed(String) }`
  - `EngineManager::start_enabled(app)`(앱 시작: enabled인 엔진 시작, 실전이면 재시작 알림), `set_enabled(mode, bool)`(즉시 시작/종료; 장중 종료는 오늘 중지 경로로 정리 후 끝, 정리 미완료면 `Stopping` 유지)
  - `Request::Shutdown` 추가.
  - 기준 엔진: `is_base(mode)` = 실행 중인 엔진 중 실전 우선. 컨텍스트(`latest.json`, `midday.json`)는 기준 엔진만 쓴다.
  - 로그·알림 접두어 `[모의]`/`[실전]`.
  - 명령 시그니처에 `mode: TradingMode` 추가: `get_dashboard`, `stop_today`, `resume_trading_now`, `resume_trading`. 신규 `get_engines() -> Vec<EngineInfo { mode, enabled, status, has_keys }>`, `set_engine_enabled(mode, enabled, confirmed: bool)`(실전 켜기는 `confirmed == true`가 아니면 Err "확인 필요").
- [ ] Step 1: 실패 테스트 — `both_engines_run_independently`(FakeBroker 2개: 모의 중지가 실전에 영향 없음), `live_missing_keys_fails_only_live`, `disable_during_session_liquidates_then_stops`(정리 매도 실패 → Stopping 유지, 재시도), `only_base_engine_writes_context`, `live_enable_requires_confirmation`.
- [ ] Step 2–4: FAIL → 구현 → PASS.
- [ ] Step 5: 커밋 `feat(stock): 모의·실전 엔진 동시 실행`

### Task 3: 화면 데이터 백엔드 — 잔고 확장·이벤트 로그·거래 조회

**Files:** Modify `broker.rs`, `kis.rs`, `runtime.rs`, `journal.rs`, `commands.rs`; Create `events.rs`

**Interfaces:**
- Produces:
  - `Position`에 `name: String`, `current_price: f64`, `eval_krw: f64` 추가(KIS 잔고 응답 필드로 채움 — 필드명은 포털/기존 픽스처로 확인). `Broker::balance() -> Result<Balance { positions: Vec<Position>, cash_krw: f64, total_eval_krw: f64 }>`(기존 `positions`/`account_value_krw`는 이를 이용).
  - 런타임 요청 `Request::Balance(oneshot)`; 30초 캐시. 엔진 꺼짐이면 명령이 `Err("엔진 꺼짐")`.
  - `events::Event { at: DateTime<FixedOffset>, level: Info|Warn|Error, service: String /* Scheduler|Strategy Engine|Order Worker|Market Data|Broker API|Trading Engine|Health Check */, message: String, detail: Option<String> }`, `events::append(dir, &Event)`(`events.jsonl`), `events::query(dir, from: NaiveDate, to: NaiveDate, level: Option<..>, service: Option<String>, text: Option<String>) -> Vec<Event>`. 런타임 주요 지점(계획, 주문·체결, 재시도, 오류, 알림, 중지/재개, 정오 결과)에서 기록.
  - `journal::trades(dir, from, to, fee_rate) -> Vec<TradeRow { at: NaiveDateTime, code, name, side, qty, price, amount, realized_pnl: Option<f64> /* 매도만, 평균단가 기준 - 추정 수수료 */, status: "체결" }>`
  - 명령: `get_trades(mode, from, to)`, `get_holdings(mode) -> HoldingsView`, `get_system_log(mode, from, to, level, service, text) -> SystemLogView { events, counts, api_latency_ms: Option<u64>, services: Vec<ServiceStatus> }`
- [ ] Step 1: 실패 테스트 — `parse_balance_reads_name_price_eval`(픽스처 확장), `events_append_and_query_filters`, `trades_realized_pnl_with_fee`, `balance_request_refused_when_engine_off`.
- [ ] Step 2–4: FAIL → 구현 → PASS.
- [ ] Step 5: 커밋 `feat(stock): 잔고·이벤트 로그·거래 내역 데이터`

### Task 4: 대시보드 데이터 확장

**Files:** Modify `commands.rs`, `runtime.rs`(RuntimeView)

**Interfaces:**
- Produces: `DashboardView`에 추가 — `metrics { total_eval: Option<f64>, total_eval_delta, month_return_pct, month_pnl, today_realized, today_realized_pct, cash: Option<f64>, cash_ratio }`, `daily_pnl: Vec<{date, pnl}>`(일지, 최대 3개월), `plan_steps: Vec<PlanStep { key, title, time: String, state: Done|Running|Stopped|Pending, judgments: Option<JudgmentPanel { decision_label, share, models: Vec<{model_id, regime, confidence, reasons}> }> }>`(6단계: 08:20 AI 시장 판단 / 08:50 오늘 계획 확정 / 09:00 장중 매매 / 12:50 정오 재판단 / 15:15 전량 정리 / 15:30 일지·채점; 시각은 설정값), `today_trades { buy_count, sell_count, buy_amount, sell_amount, hourly: Vec<{hour, buy, sell}> }`, `recent_trades: Vec<TradeRow>`(4건), `connection { system_ok, broker_ok, detail }`.
- [ ] Step 1: 실패 테스트 — `plan_steps_states_by_time_and_outcome`(정오 KeptMorning/Applied, 중지일 Stopped), `hourly_trades_bucketed`.
- [ ] Step 2–4: FAIL → 구현 → PASS.
- [ ] Step 5: 커밋 `feat(stock): 대시보드 지표·계획 단계·AI 판단 데이터`

### Task 5: 프런트 기반 — 토큰·레이아웃·탭·설정·API 모듈

**Files:** Create `src/styles/tokens.css`(또는 Tailwind theme), `src/api.ts`, `src/mocks/*`, `src/components/layout/{Sidebar,Header,ModeTabs,MobileHeader}.tsx`, `src/components/common/{Card,StatCard,Modal,Badge,Button}.tsx`, `src/components/settings/SettingsModal.tsx`; Modify `src/App.tsx`, `src/main.tsx`, `package.json`(pretendard)

- 내용: Pretendard 번들(`pretendard` npm, 외부 CDN 금지), 토큰 적용, PC 사이드바(로고 AutoTrade·메뉴 4·하단 시스템 상태)/모바일 헤더, 헤더(라벨·제목·설명·모드 탭·실행 상태·DEMO/LIVE·KST 시각·톱니바퀴), 화면 전환 상태(라우터 의존성 없이), 선택 모드 전역 상태(localStorage try/catch로 유지).
- `api.ts`: 모든 `invoke` 래핑, `window.__TAURI_INTERNALS__` 없으면 `mocks` 반환.
- 설정 모달: 엔진별 켜기(실전은 확인 모달)·투입금·키 저장, 공통 손절값, "다음 거래일부터 적용" 안내, 장 밖 보유분 있는 엔진 끄기 경고.
- [ ] 구현 → `npm run build` 통과 → `npm run dev`로 PC(1440)·모바일(390) 확인.
- [ ] 커밋 `feat(stock): 화면 기반 레이아웃·탭·설정 모달`

### Task 6: 대시보드 화면 (`dashboard-pc.png`, `dashboard-mobile.png`)

**Files:** Create `src/pages/Dashboard.tsx`, `src/components/dashboard/{MetricCards,DailyPnlChart,TradingPlan,TodayTrades,RecentTrades}.tsx`; Remove 기존 `src/components/Dashboard.tsx` 대체

- 이미지 그대로: 지표 카드 4, 일별 수익(SVG 막대·기간 필터 1주/1개월/3개월·합계), 오늘의 트레이딩 계획(진행률·단계·상태, 1·4단계 펼침 시 AI 판단 목록), 오늘의 거래(건수·금액·비율 바·시간대별 SVG 막대), 최근 거래 4건, 하단 연결 상태. 헤더 버튼: 거래 중지(실전 확인 모달), 수동 재개(모의만, 기존 `can_resume`/`resume_block` 규칙). 모바일은 이미지 순서대로 한 열.
- [ ] 구현 → build → dev에서 이미지 대조(PC·모바일) → 커밋 `feat(stock): 대시보드 재디자인`

### Task 7: 거래 내역 화면 (`trades-pc.png`)

**Files:** Create `src/pages/Trades.tsx`, `src/components/trades/*`
- 지표 카드 4, 필터(기간·매매·상태·검색·초기화), 정렬 최신순, 표 열(체결 시간·종목(코드)·구분·수량·체결가·체결 금액·실현 손익·상태), 페이지(20건), CSV 다운로드(브라우저 Blob, UTF-8 BOM). "수수료 반영(추정)" 표기.
- [ ] 구현 → build → dev 대조 → 커밋 `feat(stock): 거래 내역 화면`

### Task 8: 보유 종목 화면 (`holdings-pc.png`)

**Files:** Create `src/pages/Holdings.tsx`, `src/components/holdings/*`
- 지표 카드 4, 자산 구성 바, 보유 종목 비중 바, 표(종목·보유 수량·평균 매입가·현재가·평가 금액·평가 손익·수익률)·검색. 엔진 꺼짐이면 "엔진 꺼짐" 상태 카드.
- [ ] 구현 → build → dev 대조 → 커밋 `feat(stock): 보유 종목 화면`

### Task 9: 시스템 로그 화면 (`system-log-pc.png`)

**Files:** Create `src/pages/SystemLog.tsx`, `src/components/systemlog/*`
- 지표 카드 4(시스템 상태·증권사 API·오늘의 경고·오늘의 오류), 서비스 상태 4개, 이벤트 로그(필터·레벨 탭·표·상세 펼침·로그 다운로드), 하단 "모든 시간은 KST 기준입니다". Mock 칸은 "예시".
- [ ] 구현 → build → dev 대조 → 커밋 `feat(stock): 시스템 로그 화면`

### Task 10: README

- 엔진 두 개 운영(켜기·끄기·자동 재시작), 실전 키 등록, 데이터 폴더 구조 변경·백업 위치, 화면 안내, Mock 표기.
- [ ] 커밋 `docs(stock): 모의·실전 동시 운영 안내`
