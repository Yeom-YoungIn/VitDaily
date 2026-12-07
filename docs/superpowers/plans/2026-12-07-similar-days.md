# 경험 카드·유사일 검색 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 애널리스트가 오늘 지표를 넣으면 비슷한 과거 날의 경험 카드와 한국 장 흐름 유사일을 텍스트로 돌려주는 스크립트를 만들고, 오전·정오 프롬프트가 그것을 쓰게 한다.

**Architecture:** 앱(Rust)은 바꾸지 않는다. `scripts/similar_days.py` 하나가 데이터 폴더의 일지·원본 판단·회고·KOSPI200 일봉을 읽어 그때그때 카드를 만들고, 가중 표준화 거리로 순위를 매겨 출력한다. 프롬프트 두 개가 이 스크립트를 실행하고 한국 지표 칸을 추가로 기록한다.

**Tech Stack:** Python 3.9+ 표준 라이브러리만, unittest.

**Spec:** `docs/superpowers/specs/2026-12-07-similar-days-design.md`

## Global Constraints

- 파이썬 표준 라이브러리만 쓴다. Python 3.9에서 돌아야 한다(`X | None` 타입 표기 금지, `from __future__ import annotations` 사용 가능).
- 스크립트는 파일을 읽기만 하고 쓰지 않는다.
- 기본 데이터 폴더 `~/Library/Application Support/stock-daytrader/`, `--data`로 바꿀 수 있다.
- `--date`와 같거나 늦은 날은 어떤 비교에도 쓰지 않는다.
- 커밋은 사용자가 지시할 때만 한다(COMMON 규약). 각 Task 끝의 검증까지만 하고 커밋 단계는 없다.
- 테스트: `apps/stock-daytrader/scripts/test_similar_days.py`, 실행 `cd apps/stock-daytrader/scripts && python3 -m unittest test_similar_days -v`.

## Review Focus

1. 판단 파일이 `status: "market_closed"`이거나 `regime: null`이거나 JSON이 깨져 있음 → 그 파일만 건너뛰고 나머지로 계산(Task 2 테스트).
2. `--date`가 일봉에 아직 없는 날(오늘) → 한국 일봉 특징은 직전 거래일까지로 계산하고 `gap`은 null(Task 1 테스트).
3. 애널리스트가 지표를 하나도 안 넘김 → 경험 카드는 일봉 특징만으로 비교하고, 크래시 없이 출력(Task 5 테스트).
4. 옛 형식 회고(causes 없음) → 원인 줄에 summary를 쓴다(Task 2 테스트).
5. 같은 날 모의·실전 일지 중 한쪽만 `actual_regime`이 있음 → 있는 쪽 값을 쓴다(Task 2 테스트).

---

### Task 1: KOSPI200 일봉 특징과 이벤트 태그

**Files:**
- Create: `apps/stock-daytrader/scripts/similar_days.py`
- Create: `apps/stock-daytrader/scripts/test_similar_days.py`

**Interfaces:**
- Produces:
  - `load_daily(data: str) -> list[dict]`: `history/kospi200_daily.json`을 날짜순으로. 없으면 `[]`.
  - `korean_features(daily: list[dict], date: str) -> dict`: 키 `prev_intraday`, `trend_5d`, `streak`, `reversals_3d`, `gap`. 값은 float 또는 None. `date` 미만인 행만 "직전"으로 쓴다. `trend_5d`는 직전 5거래일 중 첫날 종가→마지막날 종가 %. `gap`은 `date` 행이 있을 때만 `(시가/직전 종가 − 1)×100`.
  - `event_tags(texts: list[str]) -> set[str]`: 키워드 → 태그 `FOMC`, `고용`(고용보고서·비농업), `CPI`(소비자물가·CPI), `만기`(만기), `실적`, `금통위`.

- [ ] **Step 1: 실패하는 테스트 작성**

```python
D = [  # date, open, close
    ("2026-12-01", 100, 101), ("2026-12-02", 102, 103), ("2026-12-03", 104, 103),
    ("2026-12-04", 102, 104), ("2026-12-07", 105, 106), ("2026-12-08", 107, 106),
]
def daily(): return [{"date": d, "open": o, "close": c} for d, o, c in D]

class KoreanFeatures(unittest.TestCase):
    def test_features_use_only_days_before(self):
        f = korean_features(daily(), "2026-12-08")
        self.assertAlmostEqual(f["prev_intraday"], (106/105 - 1) * 100)
        self.assertAlmostEqual(f["trend_5d"], (106/101 - 1) * 100)   # 12-01 종가 → 12-07 종가
        self.assertEqual(f["streak"], 2)                               # 12-04, 12-07 종가 상승
        self.assertEqual(f["reversals_3d"], 2)                         # 12-03 갭+ 장중−, 12-04 갭− 장중+
        self.assertAlmostEqual(f["gap"], (107/106 - 1) * 100)
    def test_today_missing_from_daily_has_no_gap(self):
        f = korean_features(daily(), "2026-12-09")
        self.assertIsNone(f["gap"])
        self.assertAlmostEqual(f["prev_intraday"], (106/107 - 1) * 100)

class Events(unittest.TestCase):
    def test_tags(self):
        self.assertEqual(event_tags(["미국 11월 고용보고서(한국시간 밤)", "다음 주 9일 FOMC 앞둔 경계"]), {"고용", "FOMC"})
```

- [ ] **Step 2: 실행해 실패 확인** — `python3 -m unittest test_similar_days -v` → `ImportError`/`NameError`가 아니라 단언 실패가 나도록, 함수 시그니처만 먼저 두고(본문 `return {}` 등) 다시 실행해 FAIL 확인.
- [ ] **Step 3: 구현** — `streak`는 직전 거래일부터 거꾸로 종가가 같은 방향으로 바뀐 날 수(상승 +, 하락 −). `reversals_3d`는 직전 3거래일 각각 갭 부호와 장중(종가−시가) 부호가 반대인 날 수(첫 행은 갭을 모르므로 제외).
- [ ] **Step 4: 통과 확인** — 같은 명령, `OK`.

### Task 2: 경험 일자 읽기 (일지·원본 판단·회고, 모드 합치기)

**Files:**
- Modify: `apps/stock-daytrader/scripts/similar_days.py`
- Modify: `apps/stock-daytrader/scripts/test_similar_days.py`

**Interfaces:**
- Consumes: `event_tags`.
- Produces: `load_days(data: str, before: str) -> list[dict]`. 각 원소:
  - `date: str`, `indicators: dict`(오전 원본 판단의 지표 중앙값), `midday_indicators: dict`(정오 원본 판단의 지표 중앙값), `events: set[str]`
  - `votes: dict[str,int]`(오전 regime별 표 수), `decision: str`(예: `"하락 거래 (114800)"`, `"쉼(NoJudgments)"`), `actual: str`, `midday_actual: str|None`
  - `midday: str|None`(`"오전 유지"`, `"정오 재계획 → 횡보"` 등), `index_vs_open: float|None`(`(midday_index/index_open−1)×100`), `morning_regime: str|None`
  - `modes: dict[str, dict]` 키 `"paper"`/`"live"`, 값 `{"pnl": float, "exit": str|None, "fills": int, "causes": list[tuple[str,str]]}`

규칙: 휴장일(`plan.decision.Rest.reason == "NotTradingDay"`)과 `actual_regime` 없는 날, `before` 이상인 날은 뺀다. 판단·실제 장 유형은 모의 일지 우선, 모의에 `actual_regime`이 없으면 실전 값. 원본 판단은 `judgments/<날짜>/*.json`(오전)·`judgments/<날짜>/midday/*.json`(정오) 중 `status == "ok"`만, 깨진 파일은 건너뜀. causes는 `retros/<날짜>/<모드>/*.json`을 written_at 순으로 읽어 단계별 첫 줄만, causes가 없는 옛 메모는 `("요약", summary)`.

- [ ] **Step 1: 실패하는 테스트 작성** — 임시 폴더에 픽스처를 만드는 헬퍼 `write(data, rel, obj)`와 아래 테스트.

```python
def test_merges_modes_and_reads_raw_indicators(self):
    # 12-04: 모의 일지(actual down), 실전 일지(actual null), 원본 판단 3개(sox 3.0/4.0/깨진 파일), 실전 회고(옛 형식)
    days = load_days(self.data, "2026-12-07")
    d = days[0]
    self.assertEqual(d["actual"], "down")
    self.assertEqual(d["indicators"]["sox_pct"], 3.5)              # 중앙값, 깨진 파일 무시
    self.assertEqual(d["indicators"]["kospi200_night_futures_pct"], -0.8)   # 앱이 모르는 칸도 읽는다
    self.assertEqual(set(d["modes"]), {"paper", "live"})
    self.assertEqual(d["modes"]["live"]["causes"], [("요약", "옛 요약")])
def test_skips_closed_future_and_unscored_days(self):
    # 12-05 NotTradingDay, 12-08(before 이후), 12-03 actual 양쪽 null
    self.assertEqual([d["date"] for d in load_days(self.data, "2026-12-08")], ["2026-12-04", "2026-12-07"])
def test_actual_from_live_when_paper_missing(self):
    # 12-07: 모의 actual null, 실전 actual up
    self.assertEqual(next(d for d in load_days(self.data, "2026-12-08") if d["date"] == "2026-12-07")["actual"], "up")
```

- [ ] **Step 2: 실행해 실패 확인** (시그니처만 두고 단언 실패 확인)
- [ ] **Step 3: 구현** — 중앙값은 `statistics.median`, 값이 없는 지표는 키를 빼지 말고 None.
- [ ] **Step 4: 통과 확인**

### Task 3: 설정과 거리·순위

**Files:**
- Modify: `apps/stock-daytrader/scripts/similar_days.py`
- Modify: `apps/stock-daytrader/scripts/test_similar_days.py`

**Interfaces:**
- Produces:
  - `DEFAULTS: dict` — 설계 3절 값 그대로: `weights_morning`(sox 2, nasdaq 1, sp500 0.5, usdkrw_change 1, prev_intraday 2, trend_5d 2, streak 1, reversals_3d 1, kospi200_prev 1, night_futures 2, foreign_net_buy 1.5, institution_net_buy 1, samsung_prev 0.5, hynix_prev 0.5), `weights_midday_extra`(index_vs_open 3, gap 1.5, morning_regime 1, foreign_intraday 1.5, institution_intraday 1), `event_bonus 0.3`, `max_distance 1.5`, `top_n 5`, `flow_top_n 10`, `flow_max_distance 1.0`.
  - `load_config(data: str) -> dict`: `similar_days.json`이 있으면 키 단위로 덮어쓴다(가중치 dict는 항목 단위 병합). 없거나 깨지면 DEFAULTS.
  - `FEATURE_SOURCES: dict[str, str]` — 특징 이름 → 지표 키 대응(sox→`sox_pct`, nasdaq→`nasdaq_pct`, sp500→`sp500_pct`, usdkrw_change→`usdkrw_change_pct`, kospi200_prev→`kospi200_prev_pct`, night_futures→`kospi200_night_futures_pct`, foreign_net_buy→`foreign_net_buy_krw_bn`, institution_net_buy→`institution_net_buy_krw_bn`, samsung_prev→`samsung_prev_pct`, hynix_prev→`hynix_prev_pct`, foreign_intraday→`foreign_intraday_krw_bn`, institution_intraday→`institution_intraday_krw_bn`).
  - `rank(today: dict, candidates: list[tuple[dict, object]], weights: dict, today_events: set, cand_events: list[set], event_bonus: float, max_distance: float, top_n: int) -> list[tuple[float, object]]` — `today`·후보 특징은 `{특징 이름: float|None}`.

거리 규칙(설계 3절): 특징마다 후보 전체 표준편차(`statistics.pstdev`, 값 2개 미만이거나 0이면 1)로 나눈 차의 제곱에 가중치를 곱해 합하고, 쓴 가중치 합으로 나눈 뒤 제곱근. 오늘·후보 어느 쪽이든 None이면 그 특징 제외. 쓴 가중치 합이 오늘 값이 있는 특징 가중치 합의 절반 미만이면 후보 제외. 겹친 이벤트 태그 하나당 `event_bonus`를 빼고 0 미만은 0. `max_distance` 초과 제외, 거리 오름차순 `top_n`.

- [ ] **Step 1: 실패하는 테스트 작성**

```python
def test_rank_orders_by_weighted_distance_and_cuts(self):
    cands = [({"sox": 3.0, "nasdaq": 0.0}, "near"), ({"sox": -3.0, "nasdaq": 0.0}, "far"), ({"sox": 2.0, "nasdaq": None}, "half")]
    got = rank({"sox": 3.0, "nasdaq": 0.0}, cands, {"sox": 2, "nasdaq": 1}, set(), [set()] * 3, 0.3, 1.5, 5)
    self.assertEqual([x for _, x in got], ["near", "half"])   # far는 max_distance 초과
def test_event_bonus_and_too_few_features(self):
    cands = [({"sox": 1.0}, "a"), ({"sox": 1.0}, "b")]
    got = rank({"sox": 0.0, "nasdaq": 0.0}, cands, {"sox": 1, "nasdaq": 3}, {"FOMC"}, [{"FOMC"}, set()], 0.3, 9, 5)
    self.assertEqual(got, [])   # 쓴 가중치 1 < (1+3)/2 → 둘 다 제외
def test_config_override_merges_weights(self):
    write(self.data, "similar_days.json", {"weights_morning": {"sox": 5}, "top_n": 3})
    c = load_config(self.data)
    self.assertEqual((c["weights_morning"]["sox"], c["weights_morning"]["nasdaq"], c["top_n"]), (5, 1, 3))
```

- [ ] **Step 2: 실패 확인** · **Step 3: 구현** · **Step 4: 통과 확인**

### Task 4: 한국 장 흐름 유사일

**Files:**
- Modify: `apps/stock-daytrader/scripts/similar_days.py`
- Modify: `apps/stock-daytrader/scripts/test_similar_days.py`

**Interfaces:**
- Consumes: `korean_features`, `rank`.
- Produces: `flow_days(daily: list[dict], date: str, midday: bool, cfg: dict, threshold: float) -> list[tuple[float, dict]]` — 후보는 `date` 미만이면서 직전 5거래일이 있는 일봉 행. 특징은 `prev_intraday`, `trend_5d`, `streak`, `reversals_3d`(정오면 `gap` 추가), 가중치는 `cfg["weights_morning"]`(정오면 `weights_midday_extra`의 `gap` 추가)에서 해당 키만. 각 원소 dict: `date`, `features`, `change_pct`(그날 시가→종가 %), `regime`(±threshold로 up/down/sideways). `flow_max_distance`, `flow_top_n` 적용, 이벤트 보너스 없음.
- Produces: `regime_threshold(data: str) -> float` — `settings.json`의 `scoring.regime_threshold_pct`, 없으면 0.5.

- [ ] **Step 1: 실패하는 테스트 작성**

```python
def test_flow_days_excludes_today_and_labels_regime(self):
    got = flow_days(long_daily(), "2026-12-08", False, DEFAULTS, 0.5)   # long_daily: 30거래일 픽스처
    self.assertTrue(all(d["date"] < "2026-12-08" for _, d in got))
    self.assertTrue(all(d["regime"] in ("up", "down", "sideways") for _, d in got))
    self.assertLessEqual(len(got), DEFAULTS["flow_top_n"])
def test_flow_days_empty_with_short_history(self):
    self.assertEqual(flow_days(daily()[:3], "2026-12-04", False, DEFAULTS, 0.5), [])
```

- [ ] **Step 2: 실패 확인** · **Step 3: 구현** · **Step 4: 통과 확인**

### Task 5: CLI와 출력

**Files:**
- Modify: `apps/stock-daytrader/scripts/similar_days.py`
- Modify: `apps/stock-daytrader/scripts/test_similar_days.py`

**Interfaces:**
- Consumes: Task 1–4 전부.
- Produces: `main(argv: list[str]) -> int`, `if __name__ == "__main__": sys.exit(main(sys.argv[1:]))`. 인자(설계 5절): 위치 인자 `morning|midday`, `--date`(필수), `--data`, `--sox --nasdaq --sp500 --usdkrw-chg --kospi200-prev --night-futures --foreign --institution --samsung-prev --hynix-prev`(float), 정오 전용 `--index-vs-open --gap --morning-regime {up,down,sideways} --foreign-intraday --institution-intraday`, `--events`(nargs="*").

오늘 특징 = 인자 지표 + `korean_features(daily, date)`(정오에서 `--gap`이 없으면 일봉 gap). 후보 특징 = 그날 `indicators` + 그날 `korean_features` (+ 정오면 `midday_indicators`, `index_vs_open`, `gap`, `morning_regime`은 오늘과 같으면 0 다르면 1 — 오늘 쪽은 0). 가중치 = 오전 `weights_morning`, 정오는 여기에 `weights_midday_extra`.

출력 형식(설계 2절 카드 + 3-1 블록). 첫 줄 `비슷한 날 N장 / 비교한 날 M일` 또는 `비슷한 날 없음 (비교한 날 M일)`. 이어서 빈 줄, `한국 장 흐름 유사일 K일 / 비교한 날 L일`, 한 줄씩 `날짜 · 거리 · 전일 장중 x% · 5일 y% · 연속 z · 결과 ±w% 장유형`, 끝에 `상승 a · 하락 b · 횡보 c`. 손익은 `+73,355원` 형식, 모드 표시는 `[모의]`/`[실전]`.

- [ ] **Step 1: 실패하는 테스트 작성** — `main([...])`의 stdout을 `contextlib.redirect_stdout`로 잡는다.

```python
def test_morning_prints_cards_and_flow(self):
    out = run_main(["morning", "--date", "2026-12-08", "--data", self.data, "--sox", "3.6", "--events", "고용보고서"])
    self.assertIn("비슷한 날", out.splitlines()[0])
    self.assertIn("[모의] +73,355원", out)
    self.assertIn("한국 장 흐름 유사일", out)
def test_no_indicators_still_runs(self):
    out = run_main(["morning", "--date", "2026-12-08", "--data", self.data])
    self.assertTrue(out.splitlines()[0].startswith(("비슷한 날", "비슷한 날 없음")))
def test_future_days_never_shown(self):
    out = run_main(["midday", "--date", "2026-12-07", "--data", self.data, "--index-vs-open", "-1.5", "--morning-regime", "down"])
    self.assertNotIn("2026-12-07 (", out)
    self.assertNotIn("2026-12-08", out)
```

- [ ] **Step 2: 실패 확인** · **Step 3: 구현** · **Step 4: 통과 확인**
- [ ] **Step 5: 실데이터 실행** — `python3 apps/stock-daytrader/scripts/similar_days.py morning --date 2026-12-08 --sox -6.4 --nasdaq -2.37 --usdkrw-chg 0.11` 가 예외 없이 출력되는지 본다(카드는 0~2장, 흐름 유사일은 여러 날이 정상).

### Task 6: 오전·정오 프롬프트

**Files:**
- Modify: `docs/prompts/morning-analyst.md`
- Modify: `docs/prompts/midday-analyst.md`

설계 6절 그대로:
- [ ] **Step 1:** 두 프롬프트의 조사 목록과 출력 `indicators` 예시에 한국 칸 추가 — 오전 `kospi200_night_futures_pct`, `institution_net_buy_krw_bn`, `samsung_prev_pct`, `hynix_prev_pct`; 정오는 여기에 `foreign_intraday_krw_bn`, `institution_intraday_krw_bn`. 못 찾으면 null.
- [ ] **Step 2:** "history_table에서 비슷한 날 3–5개를 직접 골라" 문장을 삭제하고, 조사 단계 뒤에 실행 지시를 넣는다: 오전은 `python3 /Users/duaduddls15/dev/VitDaily/VitDaily/apps/stock-daytrader/scripts/similar_days.py morning --date TODAY <조사한 지표> --events <events_today>`, 정오는 `midday` + `context/midday.json`의 `market_now.index_vs_open_pct`와 `morning.decision_label`에서 얻은 오전 장 유형. 스크립트 실행이 실패하면 reasons에 "경험 검색 실패"를 적고 진행.
- [ ] **Step 3:** 판단 규칙에 추가: "경험 카드가 3장 미만이면 참고만 하고 확신도를 올리지 않는다. 과거 결과로 방향을 단정하지 않는다." reasons에 `경험: 비슷한 날 N장 중 …` 한 줄과 `한국 장 흐름 유사일 M일: 상승 a·하락 b·횡보 c` 한 줄(없으면 "없음").
- [ ] **Step 4: 검증** — 두 파일에서 `history_table에서` 문자열이 없고(`grep -c` 0), 스크립트 경로가 실제 파일과 일치하는지(`ls`) 확인.

### 마무리

- [ ] 전체 테스트: `cd apps/stock-daytrader/scripts && python3 -m unittest -v` (기존 `test_kis_history` 포함) 모두 OK.
- [ ] Rust 테스트는 변경이 없으므로 생략 가능하나 `cargo test --lib`로 한 번 확인.
- [ ] 변경 요약 보고 후 멈춘다(커밋은 지시받고).
