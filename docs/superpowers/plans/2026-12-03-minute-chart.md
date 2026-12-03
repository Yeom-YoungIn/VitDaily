# 오늘 분봉 그래프 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 대시보드에 오늘 매매 종목의 분봉 선 그래프·기준선·체결 점·마지막 갱신 시각을 보여준다.

**Architecture:** 엔진(`DayRun`)이 매 틱 `update_view`에서 `ChartView`를 만들어 `RuntimeView.chart`에 넣고, `get_dashboard`가 그대로 실어 보낸다. 프런트는 `DailyPnlChart`와 같은 방식의 SVG 컴포넌트로 그린다.

**Tech Stack:** Rust(Tauri 2, serde, chrono), React 19 + TypeScript, SVG 직접 렌더링(새 의존성 없음).

**Spec:** `docs/superpowers/specs/2026-12-03-minute-chart-design.md`

## Global Constraints

- 새 npm·cargo 의존성 추가 금지.
- 파일 저장 시점(`save_bars`)은 바꾸지 않는다.
- 커밋은 사용자가 지시할 때만 한다(각 Task의 커밋 단계는 지시가 있을 때만 수행).
- 라벨 문구: `매수 기준`, `매도 기준`, `손절선`, `마지막 갱신 HH:MM`.

## Review Focus

- 엔진 꺼짐·장 시작 전·쉬는 날(`chart` 없음 또는 `bars` 빈 배열) → 빈 상태 문구, 화면 오류 없음. (Task 3 목업으로 확인)
- 분봉 1개뿐(가격 범위 0) → 0으로 나누지 않고 선/점이 그려진다. (Task 3 `priceRange` 처리)
- 정오 재계획으로 종목 변경 → 새 종목 분봉·체결만 보인다. (Task 1 체결 필터 `code == feed_code`)
- 이월 보유분만 있는 날(`plan.instrument` 없음, `feed_code`는 있음) → 종목명 빈 값이어도 코드로 표시. (Task 1)
- 기준선이 가격 범위 밖 → y축 범위에 기준선을 포함해 선이 잘리지 않는다. (Task 3)

---

### Task 1: 엔진이 ChartView를 만든다

**Files:**
- Modify: `apps/stock-daytrader/src-tauri/src/runtime.rs` (`RuntimeView`, `update_view` ~1257, tests 모듈)

**Interfaces:**
- Produces (runtime.rs, `pub`):
  ```rust
  #[derive(Debug, Clone, PartialEq, Serialize)]
  pub struct ChartLine { pub label: String, pub price: f64 }

  #[derive(Debug, Clone, PartialEq, Serialize)]
  pub struct ChartView {
      pub code: String,
      pub name: String,          // 계획 종목과 같을 때만 이름, 아니면 ""
      pub updated_at: NaiveTime, // update_view(now)의 now
      pub bars: Vec<Bar>,        // self.bars 전체(feed_code의 오늘 분봉)
      pub lines: Vec<ChartLine>,
      pub fills: Vec<Fill>,      // self.session.fills() 중 code == feed_code
  }

  fn chart_lines(strategy: Option<&StrategyKind>, day_open: Option<f64>, holding: Option<&Holding>, stop_pct: f64) -> Vec<ChartLine>
  ```
  `RuntimeView`에 `pub chart: Option<ChartView>` 추가. `feed_code`가 None이면 `chart = None`.

- [ ] **Step 1: 실패하는 테스트 작성** (runtime.rs tests)

  ```rust
  #[test]
  fn chart_lines_follow_strategy_and_holding() {
      let rr = StrategyKind::RangeRevert { band_pct: 0.3 };
      let line = |l: &str, p: f64| ChartLine { label: l.into(), price: p };
      assert_eq!(chart_lines(Some(&rr), Some(10_000.0), None, 1.5), vec![line("매수 기준", 9_970.0), line("매도 기준", 10_000.0)]);
      let h = Holding { entry_price: 10_000.0, qty: 1 };
      assert_eq!(chart_lines(Some(&StrategyKind::OpenEntry), None, Some(&h), 1.5), vec![line("손절선", 9_850.0)]);
  }

  #[test]
  fn day_view_carries_minute_chart() {
      let day = Day::new();
      day.run();
      let chart = day.view.lock().unwrap().chart.clone().expect("chart");
      assert_eq!((chart.code.as_str(), chart.name.as_str()), ("122630", "KODEX 레버리지"));
      assert!(!chart.bars.is_empty());
      assert_eq!(chart.fills.iter().map(|f| f.side).collect::<Vec<_>>(), [Side::Buy, Side::Sell]);
  }
  ```
  손절선 가격은 `risk.rs:86`과 같은 식 `entry * (100 - stop_pct) / 100`.

- [ ] **Step 2: 실패 확인**
  Run: `cd apps/stock-daytrader/src-tauri && cargo test --lib chart`
  Expected: 컴파일 에러가 아닌 실패가 나오도록, 먼저 타입·빈 함수(`vec![]` 반환, `chart: None`)를 두고 assertion 실패를 눈으로 확인.

- [ ] **Step 3: 구현** — `chart_lines` 본문, `update_view`에서 `v.chart = self.chart_view(now)` 설정. 전략은 `self.session.plan().instrument`의 `strategy`, 시가는 `self.session.day_open()`, 보유는 `self.session.holding()`, 손절 %는 `self.settings.risk.per_trade_stop_pct`.

- [ ] **Step 4: 통과 확인**
  Run: `cargo test --lib`
  Expected: 전부 PASS.

- [ ] **Step 5: 커밋(지시 시)** `feat(stock): 엔진이 오늘 분봉 차트 데이터를 화면 상태에 싣는다`

### Task 2: 대시보드 응답에 chart 포함

**Files:**
- Modify: `apps/stock-daytrader/src-tauri/src/commands.rs` (`DashboardView`, `get_dashboard`)
- Modify: `apps/stock-daytrader/src/types.ts`, `apps/stock-daytrader/src/mocks/index.ts`

**Interfaces:**
- Consumes: `runtime::ChartView`
- Produces: `DashboardView.chart: Option<ChartView>` (Rust) / `chart: ChartView | null` (TS)
  ```ts
  export interface ChartView {
    code: string; name: string; updated_at: string; // "HH:MM:SS"
    bars: { time: string; open: number; high: number; low: number; close: number; volume: number }[];
    lines: { label: string; price: number }[];
    fills: { side: "Buy" | "Sell"; code: string; qty: number; price: number; time: string }[];
  }
  ```

- [ ] **Step 1:** `get_dashboard`에서 view 잠금 블록에 `view.chart.clone()`을 함께 꺼내 `DashboardView { chart, .. }`에 넣는다(엔진이 Running이 아니면 `None`).
- [ ] **Step 2:** `Side`의 serde 표현을 확인해 TS `side` 타입을 실제 값에 맞춘다.
- [ ] **Step 3:** 목업 `getDashboard`에 069500 · RangeRevert 예시(09:00~현재 분봉, 매수/매도 기준선, 체결 없음)를 넣는다.
- [ ] **Step 4: 확인** Run: `cargo test --lib && cd .. && npx tsc --noEmit` — 모두 통과.

### Task 3: MinuteChart 컴포넌트

**Files:**
- Create: `apps/stock-daytrader/src/components/dashboard/MinuteChart.tsx`
- Modify: `apps/stock-daytrader/src/pages/Dashboard.tsx` (`dashboard-panels` 첫 카드로), `apps/stock-daytrader/src/pages/dashboard.css`

**Interfaces:**
- Consumes: `ChartView` (Task 2), `tickStep`·`tickLabel` (`chartScale.ts`)
- Produces: `export function MinuteChart({ chart }: { chart: ChartView | null })`

- [ ] **Step 1:** 헤더 `{name || code} {code}` + 우측 `마지막 갱신 HH:MM`, 큰 글씨 현재가(마지막 종가)와 시가 대비 등락률.
- [ ] **Step 2:** SVG(`viewBox="0 0 600 196"`, `DailyPnlChart`와 같은 여백 상수): x축 09:00~15:30 고정, y축 범위는 종가·기준선·체결가의 최소/최대(같으면 ±1틱), 종가 polyline, 기준선은 점선 + 우측 라벨, 체결은 매수/매도 색 원 + `<title>`.
- [ ] **Step 3:** `chart`가 null이거나 `bars`가 비면 `<p className="empty-state">오늘 받은 분봉이 없습니다. 엔진이 꺼져 있거나 장 시작 전입니다.</p>`.
- [ ] **Step 4: 확인** Run: `npm run build` 통과 → `npm run dev`로 목업 화면에서 그래프·기준선·빈 상태(목업 chart null) 눈으로 확인.
- [ ] **Step 5: 커밋(지시 시)** `feat(stock): 대시보드에 오늘 분봉 그래프 추가`
