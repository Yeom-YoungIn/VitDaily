# 엔진별 종목·위험 설정 분리 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development.

**Goal:** 모의·실전 엔진이 각자의 `mapping`·`risk`를 갖게 한다(국장·미장).
**Architecture:** `EngineSettings`에 `mapping`·`risk`를 저장하고, `load_settings`가 예전 파일을 이전한다. 최상위 `mapping`·`risk`는 `Settings::for_engine(market, mode)` 투영으로만 채워지며 저장하지 않는다.
**Spec:** `docs/superpowers/specs/2026-12-04-engine-settings-split-design.md`

## Global Constraints
- 워크트리: `/Users/duaduddls15/dev/VitDaily/VitDaily-stock-engine-settings`, 앱은 `apps/stock-daytrader`.
- TDD: 실패를 눈으로 본 뒤 구현한다(컴파일 에러는 RED가 아니다). 커밋하지 않는다. 주석은 한 줄, 한국어.
- 한 엔진의 설정을 저장해도 다른 엔진 값은 바뀌지 않는다. 이전 과정에서 기존 값이 사라지면 안 된다.
- 실제 앱 데이터(`~/Library/Application Support/stock-daytrader/settings.json`)는 건드리지 않는다.

## Review Focus
- 예전 파일(엔진에 mapping/risk 없음): 국장 두 엔진은 최상위 값, 미장 두 엔진은 `us.mapping`과 최상위 risk를 받는다. (Task 1 `legacy_mapping_risk_copied_to_each_engine`)
- 이전한 파일을 저장한 뒤 다시 읽으면 값이 그대로다(왕복). (Task 1 `engine_settings_round_trip`)
- 실전 mapping만 바꿔 저장하면 모의는 그대로다. (Task 1 `live_change_leaves_paper`)
- 이미 엔진별 값이 있는 파일은 최상위 값으로 덮지 않는다. (Task 1 legacy 테스트의 두 번째 단언)
- 저장 시 검증(종목 코드·전략 값)이 두 엔진 모두에 적용된다. (Task 1, commands.rs의 기존 검증 위치 확인)

---

### Task 1: 설정 구조·이전·투영과 사용처 (Rust)
**Files:** `src-tauri/src/config.rs`, `runtime.rs`(약 350행 설정 로드), `commands.rs`(for_market 사용처 147·239·262·288·420·501, save_settings 검증), `engine.rs`(필요한 곳만).
**Produces:**
- `EngineSettings { enabled, daily_budget_krw, mapping: Mapping, risk: RiskSettings }`
- `Settings.mapping`·`Settings.risk`와 `UsSettings.mapping`: `#[serde(skip)]`. 기본값은 Default이고, 투영으로 채운다.
- `pub fn for_engine(&self, market: Market, mode: TradingMode) -> Settings`: `for_market(market)`의 결과에서 `mapping`·`risk`를 그 엔진 값으로 바꾼다.
- `load_settings`: JSON 단계에서 국장 `engines.*`·미장 `us.engines.*`에 `mapping`/`risk`가 없으면 위 규칙대로 복사한다. 엔진 객체가 아예 없는 단일 엔진 시절 이전과도 함께 동작해야 한다.
- 사용처 처리:
  - mode를 아는 곳(runtime 엔진, 거래 내역·회고·대시보드처럼 mode를 받는 명령)은 `for_engine`을 쓴다.
  - mode가 없는 곳은 지금처럼 `for_market`을 쓰되, mapping·risk를 읽지 않는지 확인한다.
  - 종목명 조회처럼 mapping을 읽는 곳은 그 mode의 값을 쓴다.
- [ ] RED:
  - `legacy_mapping_risk_copied_to_each_engine`
  - `engine_settings_round_trip`(save → load가 같다)
  - `live_change_leaves_paper`
  - `for_engine_projects_engine_mapping_and_risk`
  - 실패를 확인한다.
- [ ] 구현한다. 기존 테스트 중 최상위 mapping/risk 저장을 전제로 한 것은 새 구조에 맞게 고친다. `cargo test --lib`이 모두 통과하고 `cargo build`가 성공해야 한다.

### Task 2: 설정 화면·타입·목 (React)
**Files:** `src/types.ts`(Settings·EngineSettings), `src/components/settings/SettingsModal.tsx`, `src/mocks/index.ts`.
**Consumes:** Task 1 JSON 형태. `get_settings`의 최상위에는 더 이상 `mapping`·`risk`가 없고, `engines.paper|live.mapping/risk`, `us.engines.paper|live.mapping/risk`로 온다.
- 종목 매핑과 위험 한도 섹션 위에 엔진 선택(모의 투자 / 실전 투자, 기존 버튼 그룹 스타일 재사용)을 둔다. 기본값은 현재 화면의 mode다. 미장 탭이면 `us.engines`를 편집한다.
- 섹션 제목이나 설명에 편집 중인 엔진을 표시한다("모의 투자 설정을 바꿉니다"처럼).
- 저장은 기존처럼 Settings 전체를 보낸다.
- [ ] `npm run build`가 통과해야 한다. mock 모드에서 설정 창을 열어 엔진을 바꿔 가며 값이 따로 유지되는지 스크린샷 두 장으로 확인한다.
