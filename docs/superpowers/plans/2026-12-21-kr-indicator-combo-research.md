# 국장 일봉 지표 조합 탐색 (1~3단계) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 069500 일봉 지표 약 55종의 조건을 2개·3개로 묶어 2010~2021년에 거르고(1단계), 2022~2025-11에 고르고(2단계), 최근 1년 분봉을 실제 엔진으로 한 번 재생해(3단계) 상승·하락 규칙을 확정하거나 탐색을 끝낸다.

**Architecture:** 분석은 Python(`apps/stock-daytrader/research/`)이다. 일봉 재수집 → 지표 계산 → 방향이 붙은 조건 → 조건 충족을 날짜별 불리언 행렬로 만든 뒤 조합을 계산한다. 3단계는 저장소 예제 `src-tauri/examples/indicator_rule_replay.rs`가 Python이 쓴 날짜별 방향 파일을 읽어 실제 `simulate_day`로 15분 돌파를 재생한다. 앱 런타임 코드는 이 계획에서 바꾸지 않는다.

**Tech Stack:** Python 3.15 + numpy/pandas(`research/venv`), unittest, Rust 예제(cargo), KIS Open API 모의 서버(일봉 조회만)

**Spec:** `docs/superpowers/specs/2026-12-21-kr-indicator-combo-paper-design.md`

**범위:** 설계 1~3단계만 다룬다. 4단계(국장 모의 엔진 연결)는 3단계를 통과했을 때 별도 계획으로 쓴다. 통과하지 못하면 앱 변경 없이 끝나므로 미리 만들지 않는다.

## Global Constraints

- 데이터 폴더 `DATA = ~/Library/Application Support/stock-daytrader`. 기존 `research/daily/*.json`은 덮어쓰지 않는다. 새 일봉은 `DATA/research/daily_v/{069500,114800}.json`.
- 구간(코드 상수가 아니라 사전 등록 파일 `research/indicator_combo/prereg.json`에서 읽는다): 1단계 `2010-01-01`~`2021-12-31`, 2단계 `2022-01-01`~`2025-11-25`, 3단계 분봉 `2025-11-26`~`2026-12-21`.
- 1·2단계 코드는 구간 끝 이후 행을 입력 단계에서 잘라낸다. 잘라낸 뒤 계산한다.
- 지표는 069500 일봉(수정주가, `FID_ORG_ADJ_PRC=0`)으로 계산하고, D일 조건은 D-1 종가까지의 값으로 정한다.
- 일봉 손익 근사(1·2단계): 방향 ETF(상승 069500, 하락 114800)를 시가 매수·종가 매도, 저가 ≤ 시가 × 0.99이면 −1%, 왕복 비용 0.13%(수수료 0.015%×2 + 슬리피지 0.05%×2). 신호 없는 날 0.
- 신호 빈도 하한: 그 구간 거래일의 20% 이상. 1단계 방향별 상위 50개, 가짜 데이터 탐색 20회, 2단계 방향별 1위, 1위가 0 이하이면 그 방향 규칙 없음.
- 같은 날 상승·하락 규칙이 모두 맞으면 쉰다.
- 3단계는 한 번만 돌린다. 결과를 보고 규칙·조건·기간을 바꾸지 않는다.
- 각 단계 실행 전 사전 등록 파일을 먼저 커밋 가능한 상태로 적고, 실행 뒤 고치지 않는다.
- Python 테스트: `apps/stock-daytrader/research`에서 `"$HOME/Library/Application Support/stock-daytrader/research/venv/bin/python" -m unittest test_indicator_combo -v`. Rust: `apps/stock-daytrader/src-tauri`에서 `cargo build --release --example indicator_rule_replay`.
- KIS 호출은 장 마감 후(15:40 이후) 또는 장 전 07:00 이전에만, 모의 키(`kis_history.secrets()`·`paper_token`)로 한다.
- 커밋은 사용자 지시가 있을 때만 한다. 메시지 `feat(stock): <한국어 제목>` + `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- 각 단계 결과는 Notion "의사결정 기록"에 검증 기록으로 남기고 주제 "매매 규칙과 손실 관리"를 고친다(CLAUDE.md 규칙).

## Review Focus

1. **미래 데이터 누출(지표):** D일 조건이 D일 이후 가격에 따라 바뀌면 안 된다. → Task 2 테스트 `test_conditions_ignore_same_day_and_later_rows`
2. **구간 누출(단계):** 1단계가 2022년 이후, 2단계가 2025-11-26 이후 일봉을 읽으면 안 된다. → Task 4 테스트 `test_stage_slices_cut_future_rows`
3. **지표 준비 기간:** 상장 초기·장기 지표(일목 52일, 이평 120일)의 NaN 구간은 조건 거짓이어야 하고 예외가 나면 안 된다. → Task 2 테스트 `test_warmup_nan_is_false`
4. **상승·하락 동시 발동:** 같은 날 두 규칙이 맞으면 쉼이어야 한다. → Task 5 테스트 `test_both_rules_firing_rests`
5. **분봉 평가일 불일치:** 3단계 평가일이 기존 백테스트의 232일과 같아야 비교가 맞는다. → Task 6 검증(항상 상승·항상 하락 재현)

---

### Task 1: 일봉 재수집 (거래량 포함)

**Files:**
- Create: `apps/stock-daytrader/research/daily_fetch.py`
- Create: `apps/stock-daytrader/research/test_indicator_combo.py` (이 계획의 Python 테스트를 모두 여기에 둔다)

**Interfaces:**
- Consumes: `scripts/kis_history.py`의 `Kis(key, sec, token, settings)`, `Kis.get(path, tr, query) -> dict`, `secrets()`, `paper_token(now, key, sec)`, `wjson(path, obj)`, `DATA`
- Produces: `parse_daily(rows: list[dict]) -> list[dict]` (각 원소 `{"date": "YYYY-MM-DD", "open", "high", "low", "close": float, "volume": int, "value": int}`, 날짜 오름차순, 중복 날짜 없음), 파일 `DATA/research/daily_v/{code}.json`, CLI `python daily_fetch.py 069500 114800`

- [ ] **Step 1: 실패 테스트 작성** — `ParseDailyTest.test_maps_fields_sorts_and_dedupes`: KIS `output2` 형태 행 3개(같은 날짜 2개, 역순)를 넣으면 2행, 오름차순, `stck_oprc/hgpr/lwpr/clpr/acml_vol/acml_tr_pbmn` → `open/high/low/close/volume/value`. `test_skips_rows_without_date`: `stck_bsop_date`가 빈 행은 버린다.
- [ ] **Step 2: 실패 확인** — 위 테스트 명령, 기대: `parse_daily` 단언 실패(빈 리스트를 반환하는 본문을 먼저 둔다)
- [ ] **Step 3: 구현** — `parse_daily`와 `fetch(kis, code, start: date, end: date) -> list[dict]`. `inquire-daily-itemchartprice`(`FHKST03010100`, `FID_COND_MRKT_DIV_CODE=J`, `FID_PERIOD_DIV_CODE=D`, `FID_ORG_ADJ_PRC=0`)를 끝 날짜부터 거꾸로 100행씩 페이징한다(`kis_history.append_index`와 같은 방식). `main`은 2009-12-01~오늘을 받아 저장한다.
- [ ] **Step 4: 통과 확인** — 테스트 PASS
- [ ] **Step 5: 실제 수집과 대조** — 장 마감 후 `python daily_fetch.py 069500 114800` 실행. 기대: 069500 4,100행 이상, 첫 날짜 ≤ 2010-01-04, `volume > 0` 비율 99% 이상. 기존 `research/daily/069500.json`과 같은 날짜의 종가 비율을 출력해 수정주가 차이가 날짜에 따라 일정한 배수인지 확인하고, 결과를 Task 3 사전 등록 파일의 "데이터" 절에 적는다.
- [ ] **Step 6: 보고** — 변경 요약(커밋은 지시 시)

### Task 2: 지표와 방향 조건

**Files:**
- Create: `apps/stock-daytrader/research/indicators.py`
- Create: `apps/stock-daytrader/research/conditions.py`
- Test: `apps/stock-daytrader/research/test_indicator_combo.py`

**Interfaces:**
- Consumes: Task 1의 `daily_v/069500.json` 형식
- Produces:
  - `indicators.compute(df: pd.DataFrame) -> pd.DataFrame` — 입력 인덱스 날짜, 열 `open high low close volume value`. 출력은 같은 인덱스, 지표 열(이름 예: `rsi14`, `bb_up20`, `bb_dn20`, `macd`, `macd_sig`, `adx14`, `pdi14`, `mdi14`, `vp_res`, `vp_sup` …). D행 값은 D일 종가까지로 계산한 값(시프트 없음).
  - `conditions.CONDITIONS: list[Condition]`, `Condition = NamedTuple(id: str, indicator: str, direction: Literal["up","down",None], rule: Callable[[pd.DataFrame], pd.Series])`
  - `conditions.matrix(ind: pd.DataFrame) -> pd.DataFrame` — 인덱스 날짜 D, 열 조건 id, 값 bool. **D행은 D-1 지표로 평가**(여기서 한 번만 `shift(1)`), NaN은 False.

- [ ] **Step 1: 실패 테스트 작성**
  - `test_conditions_ignore_same_day_and_later_rows`: 합성 일봉 400일에서 300번째 날 D의 `matrix` 행을 구하고, D 이후 가격을 3배로 바꿔도 D행이 같다(`shadow_sideways` 테스트와 같은 방식).
  - `test_warmup_nan_is_false`: 처음 60행의 `matrix`가 예외 없이 계산되고 지표가 NaN인 조건은 False다.
  - `test_rsi_monotonic_rise_is_100`: 매일 오르는 종가 30일이면 `rsi14` 마지막 값 100.
  - `test_every_condition_has_known_direction_and_unique_id`: 모든 `Condition.direction`이 `"up"`, `"down"`, `None` 중 하나이고 id가 겹치지 않는다. 방향 있는 조건이 상승·하락 각각 1개 이상이다.
- [ ] **Step 2: 실패 확인** — 단언 실패
- [ ] **Step 3: 구현** — 설계 7절 목록 전부. 파라미터는 증권사 차트 기본값(표준 값: RSI 14, 볼린저 20·2σ, MACD 12·26·9, 스토캐스틱 Fast 5·3 / Slow 5·3·3, CCI 20, ADX/DMI 14, Williams %R 14, MFI 14, 이격도 20, 투자심리도 10, 신심리도 10, 일목 9·26·52, Parabolic SAR 0.02·0.2, Envelopes 20·6%, Price Channels 20, TRIX 12·9, Aroon 25, CMF 20, Chaikin OSC 3·10, CMO 9, RMI 14·5, RVI 10, Mass Index 9·25, Momentum 10, Sonar 9·9, NCO 9, VR 20, Volume OSC 5·10, ATR 14, BWI 20, Elder Ray 13, Stochastic RSI 14·14, Stochastic Momentum 10·3·3, AB Ratio 26, 피봇 전일 고·저·종, 매물대 최근 60일 가격 구간 10개). 증권사 기본값이 위와 다르면 증권사 값을 따르고 사전 등록에 적는다. 같은 계산인 강세/약세판과 보조지표판은 하나로 합친다. 조건 형태와 기준값은 설계 7절 "조건"을 따른다(지표당 약 4개).
- [ ] **Step 4: 통과 확인** — PASS
- [ ] **Step 5: 보고**

### Task 3: 사전 등록 파일

**Files:**
- Create: `apps/stock-daytrader/research/indicator_combo/prereg.json`
- Create: `apps/stock-daytrader/research/indicator_combo/PREREG.md`

**Interfaces:**
- Consumes: Task 2의 `CONDITIONS`, Task 1 Step 5 대조 결과
- Produces: `prereg.json` 키 `stage1 {start, end}`, `stage2 {start, end}`, `stage3 {start, end}`, `min_signal_ratio: 0.2`, `stage1_top: 50`, `null_runs: 20`, `null_quantile: 0.95`, `stop_pct: 1.0`, `cost_pct: 0.13`, `max_size: 3`, `seed: 1`, `conditions_sha256`(조건 id 목록 정렬 후 해시)

- [ ] **Step 1: 작성** — `PREREG.md`에 데이터(Task 1 Step 5 결과), 지표·파라미터 표, 조건 id·방향·기준값 전체 목록(`conditions.py`에서 생성해 붙임), 조합 규칙, 손익 근사, 단계별 선택·통과 조건(설계 8절 그대로)을 적는다. 작성 날짜를 적는다.
- [ ] **Step 2: 확인** — `python -c "import json;json.load(open('indicator_combo/prereg.json'))"` 성공, `conditions_sha256`이 현재 `CONDITIONS`와 일치(Task 4의 로더가 불일치 시 중단)
- [ ] **Step 3: 사용자에게 사전 등록 보고** — 조건 수, 예상 조합 수를 알리고 1단계 실행 전에 멈춘다. 이후 이 두 파일은 고치지 않는다.

### Task 4: 조합 탐색 엔진과 1단계

**Files:**
- Create: `apps/stock-daytrader/research/indicator_combo.py`
- Test: `apps/stock-daytrader/research/test_indicator_combo.py`

**Interfaces:**
- Consumes: Task 1 파일, Task 2 `compute`·`matrix`·`CONDITIONS`, Task 3 `prereg.json`
- Produces:
  - `load_stage(name: Literal["stage1","stage2"], prereg) -> (cond: pd.DataFrame, pnl: pd.DataFrame)` — 일봉을 구간 끝에서 **먼저 자른 뒤** 지표·조건을 계산하고 구간 시작부터 남긴다. `pnl` 열 `up`, `down`(일봉 손익 근사, %).
  - `day_pnl(etf: pd.DataFrame, stop_pct: float, cost_pct: float) -> pd.Series`
  - `search(cond, pnl, direction: Literal["up","down"], max_size: int, min_ratio: float) -> pd.DataFrame` — 열 `combo`(조건 id 튜플), `mean`(전체 거래일 기준 하루 평균 %), `ratio`(신호 빈도), `n`(신호일). `mean` 내림차순.
  - CLI `python indicator_combo.py stage1` → `DATA/research/indicator_combo/stage1_{up,down}.csv`(상위 50), `stage1_null.json`(가짜 탐색 회차별 1위 `mean`), 요약 출력

- [ ] **Step 1: 실패 테스트 작성**
  - `test_day_pnl_stop_and_cost`: 시가 100·저가 98.9·종가 101 → −1.13, 시가 100·저가 99.5·종가 101 → +0.87.
  - `test_search_matches_brute_force`: 무작위 조건 6개·200일에서 `search(max_size=3, min_ratio=0)` 결과가 itertools로 직접 계산한 `mean`과 같다(소수 9자리).
  - `test_search_drops_rare_and_wrong_direction`: 빈도 10% 조건은 `min_ratio=0.2`에서 빠지고, 하락 조건은 상승 탐색에 나오지 않으며 방향 없는 조건 단독 조합도 나오지 않는다.
  - `test_stage_slices_cut_future_rows`: `load_stage("stage1")`의 마지막 날짜가 `2021-12-31` 이하이고, 2022년 이후 일봉을 0으로 바꿔도 `cond`·`pnl`이 같다.
- [ ] **Step 2: 실패 확인** — 단언 실패
- [ ] **Step 3: 구현** — 조건을 날짜 축 불리언 numpy 배열로 두고, 단일 → 2개 → 3개 순으로 확장한다. 3개 묶음은 빈도 하한을 통과한 2개 묶음에서만 확장한다(AND는 빈도를 늘리지 않으므로 결과가 같다). 같은 지표의 조건끼리는 묶지 않는다. 가짜 탐색은 `pnl` 행 순서를 `seed`부터 회차별로 섞어 같은 `search`를 돌리고 회차별 1위 `mean`을 저장한다.
- [ ] **Step 4: 통과 확인** — PASS
- [ ] **Step 5: 1단계 실행** — `python indicator_combo.py stage1`. 출력: 조건 수, 방향별 시험 조합 수, 빈도 통과 수, 1위 `mean`, 가짜 1위 분포의 95% 지점. 진짜 1위가 가짜 95% 지점 이하인 방향이 있으면 2단계 전에 멈추고 사용자에게 보고한다(설계 8절).
- [ ] **Step 6: 기록** — Notion 검증 기록(1단계), 결과 파일 경로 포함. 보고.

### Task 5: 2단계 선택과 날짜별 방향 파일

**Files:**
- Modify: `apps/stock-daytrader/research/indicator_combo.py`
- Test: `apps/stock-daytrader/research/test_indicator_combo.py`

**Interfaces:**
- Consumes: Task 4 `load_stage`, `stage1_{up,down}.csv`
- Produces:
  - `evaluate(cond, pnl, combos: list[tuple[str,...]], direction, min_ratio) -> pd.DataFrame` (열 `combo mean ratio n`, 빈도 미달 제외)
  - `decide(cond_row: pd.Series, up: tuple[str,...] | None, down: tuple[str,...] | None) -> Literal["up","down","rest"]`
  - CLI `stage2` → `DATA/research/indicator_combo/final_rules.json` `{"up": [ids] | null, "down": [ids] | null}`
  - CLI `signals` → `DATA/research/indicator_combo/signals_stage3.json` `{"YYYY-MM-DD": "up"|"down"|"rest"}`. 2025-11-26~2026-12-21의 각 날짜 D를 D-1까지의 일봉으로 계산한다(그날 이후 행을 잘라 계산).

- [ ] **Step 1: 실패 테스트 작성**
  - `test_both_rules_firing_rests`: 상승·하락 조합이 모두 참인 행 → `"rest"`, 하나만 참 → 그 방향, 규칙 `None` 방향은 무시.
  - `test_stage2_keeps_only_stage1_candidates`: `evaluate`에 넘긴 조합 외의 조합이 결과에 없다.
  - `test_signals_use_only_prior_days`: `signals` 계산 함수에서 D일 결과가 D일 이후 가격 변경에 영향받지 않는다.
- [ ] **Step 2: 실패 확인** — 단언 실패
- [ ] **Step 3: 구현** — 2단계는 1단계 후보 100개만 `evaluate`하고 방향별 `mean` 1위를 고른다. 1위 `mean ≤ 0`이면 그 방향 `null`. 두 방향 모두 `null`이면 `final_rules.json`을 쓰고 "3단계 진행 없음"을 출력하고 끝낸다.
- [ ] **Step 4: 통과 확인** — PASS
- [ ] **Step 5: 2단계 실행·기록** — `python indicator_combo.py stage2` 후(규칙이 있으면) `python indicator_combo.py signals`. 방향별 1위 조합, 2단계 `mean`·빈도, 신호 일수를 Notion 검증 기록(2단계)에 남기고 보고한다. 규칙이 없으면 여기서 탐색을 끝낸다.

### Task 6: 3단계 분봉 재생 (한 번)

**Files:**
- Create: `apps/stock-daytrader/src-tauri/examples/indicator_rule_replay.rs`
- Modify: `apps/stock-daytrader/research/indicator_combo.py` (CLI `stage3` 요약)

**Interfaces:**
- Consumes: `signals_stage3.json`, `DATA/history/<날짜>/{069500,114800}.json`, `history/kospi200_daily.json`, 라이브러리 `backtest::{simulate_day, DayInput}`, `config::load_settings(...).for_engine(Market::Kr, TradingMode::Live)`, `StrategyKind::OpeningRangeBreakout { minutes: 15 }`
- Produces: 인자 `<policy> [signals.json]`(`policy` ∈ `rule|up|down`, `signals.json`은 `rule`일 때만 필요), 표준출력 CSV `date,actual,assumed,policy,pnl,traded,exit,buy_time`. 평가일 포함 규칙은 거래량 백테스트(`/tmp/vol-confirm/sd/examples/volconfirm.rs`)와 같다: 두 ETF 모두 09:00~09:14 분봉이 있는 날, 앞 20 포함일 제외. `rule`에서 `rest`인 날은 pnl 0, traded 0.
  - CLI `python indicator_combo.py stage3 <rule.csv> <up.csv> <down.csv>` → 누적 손익, 하루 평균, 날짜 단위 부트스트랩(10,000회, seed 1) 95% 구간, 맞은/틀린 날 진입 수, 매일 쉬기·항상 상승·항상 하락과 비교, 실전 일지(`live/journal/*.json`의 `realized_pnl_krw`, 같은 날짜만)와 비교.

- [ ] **Step 1: 재현 검증 먼저** — 규칙 없이 `up`·`down` 정책만 실행: `cargo run --release --example indicator_rule_replay -- up > /tmp/up.csv`(down 동일). Task 5보다 먼저 돌려도 된다. 기대: 평가일 232일, 하루 평균 상승 −244원·하락 +309원(전체), 검증 구간 77일 상승 −956원·하락 +768원(2026-12-21 거래량 백테스트와 같은 값). 다르면 원인을 찾기 전에 진행하지 않는다.
- [ ] **Step 2: 3단계 실행(한 번)** — `cargo run --release --example indicator_rule_replay -- rule "$DATA/research/indicator_combo/signals_stage3.json"`로 실행하고 `stage3` 요약을 출력한다.
- [ ] **Step 3: 판정** — 232일 누적 손익 > 0이면 통과, 아니면 탐색 종료. 결과를 바꾸려고 규칙·조건을 고치지 않는다.
- [ ] **Step 4: 기록·보고** — Notion 검증 기록(3단계)과 주제 "매매 규칙과 손실 관리" 갱신. 통과 시 4단계(모의 연결) 계획 작성을 사용자에게 제안하고 멈춘다.
