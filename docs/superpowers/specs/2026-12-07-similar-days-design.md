# 경험 카드·유사일 검색 설계

작성 2026-12-07 · 브랜치 `feat/similar-days` (`feat/retro-revamp` 위)

## 의도

오전·정오 애널리스트는 지금 뉴스와 시황으로만 판단한다. 여기에 **비슷한 장에서 앱이 실제로 어떻게 판단·거래했고 결과가 어땠는지**를 근거로 더해 판단 정확도를 올린다. 경험 전체를 넣으면 컨텍스트가 커지므로, 오늘과 비슷한 날만 골라 넣는다.

## 목표 · 비목표 · 반목표

- 목표: 애널리스트가 오늘 지표를 넣으면 비슷한 과거 날 상위 N장(기본 5)의 경험 카드를 받는다. 오전과 정오 둘 다.
- 목표: 카드에는 판단 분포, 실제 장 유형, 거래 결과, 회고 원인이 들어간다.
- 목표: 미국장뿐 아니라 한국 시황(전일 장중 흐름, 단기 추세, 되돌림, 예상 갭, 수급)으로도 비슷한 날을 찾는다. 앱이 맞히는 것은 시가→종가이고 간밤 미국장은 대부분 시가 갭에 반영되므로, 장중 방향은 한국 쪽 상태가 더 좌우할 수 있다.
- 목표: 거래 기록이 없는 과거 1년(KOSPI200 일봉)도 "한국 장 흐름 유사일"로 보여 줘 데이터가 적은 초기를 보완한다.
- 비목표: 앱 코드(Rust) 변경, 별도 경험 저장소, 임베딩·벡터 DB, 판단 자동 보정(투표 가중치 변경 등).
- 반목표: 표본이 적은데 과거 결과로 방향을 단정하게 만드는 것. 비슷한 날이 없는데 억지로 카드를 내주는 것.

## 제약

- 오늘 지표(간밤 SOX·나스닥 등)는 애널리스트가 08:20에 웹 조사로 얻는다. 앱은 전날 마감 때 컨텍스트를 쓰므로 미리 고를 수 없다. → 검색은 애널리스트가 지표를 얻은 뒤에 한다.
- 애널리스트는 Orca 자동화로 도는 Claude/Codex 에이전트이고, 셸에서 스크립트를 실행할 수 있다.
- 데이터는 아직 적다(일지 5일 안팎, 지표 있는 날 3일). 몇 주 쌓이기 전에는 대부분 "비슷한 날 없음"이 정상이다.
- 기존 스크립트 관례: `apps/stock-daytrader/scripts/*.py`, 파이썬 표준 라이브러리만, 같은 폴더 `test_*.py`(unittest).

## 접근 (검토한 안)

| 안 | 내용 | 결정 |
|---|---|---|
| **A. 애널리스트가 검색 스크립트 실행** | 앱은 그대로. 애널리스트가 지표를 조사한 뒤 스크립트에 넣고 상위 N장만 읽는다 | **채택.** 오늘의 실제 지표로 고르고, 컨텍스트에는 N장만 들어간다 |
| B. 앱이 전날 밤 미리 선별 | 전일 KOSPI·환율로 골라 `latest.json`에 넣음 | 간밤 미국장을 반영하지 못해 기각 |
| C. `history_table` 행 확장 | 행마다 거래·원인을 붙이고 애널리스트가 직접 고름 | 날이 쌓일수록 컨텍스트가 커져 기각 |

## 설계

### 1. 데이터 원천 (카드는 저장하지 않고 검색할 때마다 만든다)

데이터 폴더 `~/Library/Application Support/stock-daytrader/`:

- `paper/journal/<날짜>.json`, `live/journal/<날짜>.json`: 일지(DayRecord). judgments(지표·이벤트·판단), plan, fills, realized_pnl_krw, actual_regime, midday_judgments, midday_outcome, midday_index, index_open, midday_actual_regime.
- `judgments/<날짜>/*.json`, `judgments/<날짜>/midday/*.json`: 원본 판단 파일. 앱은 모르는 `indicators` 칸을 일지에 옮길 때 버리므로, **지표는 일지가 아니라 이 원본에서 읽는다.** 같은 날 여러 모델 파일이 있으면 각 지표의 null 아닌 값 중앙값을 쓴다.
- `history/kospi200_daily.json`: KOSPI200 일봉(date, open, close), 2025-11-17부터 약 1년. 한국 장 흐름 특징을 계산한다. 일봉에 없는 날짜는 검색일 전 일지의 유효한 시가·종가로 보충한다. 주말과 확인된 휴장일을 제외한 직전 거래일 데이터가 비면 경고를 표시하고 일봉 특징과 한국 흐름 비교를 생략한다.
- `retros/<날짜>/<모드>/*.json`: 회고 메모. 새 형식의 `causes[{stage, text}]`. 옛 형식이면 summary만.
- 휴장일(`plan.decision.Rest.reason == "NotTradingDay"`)과 `actual_regime`이 없는 날(장중 종료·오늘)은 카드에서 뺀다. 오늘 날짜도 뺀다.

### 2. 경험 카드 (하루 1장, 모의·실전 합침)

같은 날 두 모드 일지가 다 있으면 한 장으로 합친다. 장 판단과 결과는 같고, 거래와 주문 문제만 모드별로 적는다.

```
2026-12-04 (금) · 거리 0.42 · 이벤트: 고용보고서
지표  SOX +3.9 · 나스닥 +0.3 · 환율 -0.37% · 전일 KOSPI200 +3.2
판단  하락 3 · 횡보 1 → 하락 거래 (114800)        실제: 하락
정오  오전 유지 (오전 대비 -3.4%)                  정오→종가: 하락
거래  [모의] +73,355원 (강제 청산)  [실전] 없음
원인  판단: 갭 상승 뒤 차익 매물 판단이 맞음 / 전략: ...
```

- 지표는 그날 원본 판단 파일들의 지표 중앙값(1절).
- 원인은 그날 그 모드의 모델별 최신 유효 회고 메모에서 읽고 단계당 한 줄만 남긴다. 작성 시각이 없거나 유효하지 않은 메모는 건너뛴다.
- 손익은 `realized_pnl_krw`를 쓴다. 정오에 계획이 바뀐 날은 "정오 재계획 → <장 유형>"으로 적는다.

### 3. 유사도

- 미국 특징(애널리스트 지표): `sox_pct`, `nasdaq_pct`, `sp500_pct`, `usdkrw_change_pct`.
- 한국 특징 — 스크립트가 일봉에서 계산(그날 기준 직전 거래일까지만 사용):
  - `prev_intraday_pct`: 전일 시가→종가 %
  - `trend_5d_pct`: 직전 6개 종가로 계산한 5거래일 누적 등락 %
  - `streak`: 연속 상승(+)·하락(−) 일수(종가 기준)
  - `reversals_3d`: 직전 3거래일 중 장중 방향이 시가 갭 방향과 반대였던 날 수(갭 = 시가 − 전일 종가)
- 한국 특징 — 애널리스트 지표: `kospi200_prev_pct`, `foreign_net_buy_krw_bn`, 새 칸 `kospi200_night_futures_pct`(야간선물 등락, 예상 갭), `institution_net_buy_krw_bn`, `samsung_prev_pct`, `hynix_prev_pct`(6절).
- 정오 모드 추가 특징: `index_vs_open_pct`(정오 지수/시가 − 1, 일지의 `midday_index`·`index_open`), `gap_pct`(실제 시가 갭, 일봉), 오전 결정 장 유형(같으면 0, 다르면 1), 새 칸 `foreign_intraday_krw_bn`·`institution_intraday_krw_bn`(오전 장중 순매수).
- 거리 = 가중 표준화 유클리드. 특징마다 카드 전체의 표준편차로 나눈다(표준편차가 0이거나 카드가 2장 미만이면 1). 오늘이나 카드 어느 쪽이든 값이 null인 특징은 빼고, 남은 가중치 합으로 정규화한다. 남은 가중치가 전체의 절반 미만이면 그 카드는 제외한다.
- 이벤트 보너스: 오늘 이벤트 태그와 카드 이벤트 태그가 겹치면 겹친 태그 하나당 거리에서 `event_bonus`를 뺀다(0 미만은 0). 태그는 `events_today` 문자열에서 키워드로 뽑는다: FOMC, 고용(고용보고서·비농업), CPI(소비자물가), 만기(옵션·선물 만기), 실적, 금통위.
- `max_distance`보다 먼 카드는 버린다. 남은 카드 중 거리순으로 상위 `top_n`장.
- 기본 가중치(한국 쪽을 미국과 같거나 더 높게): 미국 `sox 2, nasdaq 1, sp500 0.5, usdkrw_change 1`, 한국 `prev_intraday 2, trend_5d 2, streak 1, reversals_3d 1, kospi200_prev 1, night_futures 2, foreign_net_buy 1.5, institution_net_buy 1, samsung_prev 0.5, hynix_prev 0.5`. 정오는 `index_vs_open 3, gap 1.5, morning_regime 1, foreign_intraday 1.5, institution_intraday 1`을 더한다. `event_bonus 0.3`, `max_distance 1.5`, `top_n 5`. 처음 정한 값이고 데이터가 쌓이면 조정한다.

### 3-1. 한국 장 흐름 유사일 (거래 기록 없는 과거 포함)

- 대상: 일봉이 있는 모든 거래일(경험 카드가 있는 날 포함). 특징은 한국 일봉 특징 4개(`prev_intraday`, `trend_5d`, `streak`, `reversals_3d`)다. 정오 모드면 일봉으로 계산되는 `gap`을 더한다. `index_vs_open`은 일봉에 정오 값이 없어 쓰지 않는다.
- 그날 결과는 일봉의 시가→종가 %와 장 유형(±`regime_threshold_pct`, 기본 0.5. `settings.json`의 `scoring.regime_threshold_pct`를 읽는다).
- 출력은 경험 카드 아래 별도 블록으로, 상위 `flow_top_n`(기본 10)일을 한 줄씩: 날짜, 거리, 특징 요약, 그날 결과. 끝에 "상승 a · 하락 b · 횡보 c" 집계 한 줄.
- 같은 가중치 표의 한국 일봉 특징 가중치와 `flow_max_distance`(기본 1.0)를 쓴다.

### 4. 설정

- `~/Library/Application Support/stock-daytrader/similar_days.json`(선택). 없거나 일부 키만 있으면 스크립트 기본값으로 채운다.
- `settings.json`에 넣지 않는다. 앱 설정 화면이 저장할 때 모르는 키를 지울 수 있다.

### 5. 스크립트 인터페이스

`apps/stock-daytrader/scripts/similar_days.py` (자동화는 메인 체크아웃 경로로 실행한다)

```
python3 similar_days.py morning --date 2026-12-08 --sox 3.9 --nasdaq 0.3 --sp500 0.06 \
    --usdkrw-chg -0.37 --kospi200-prev 3.17 --night-futures -0.8 --foreign 933.1 --institution -120 \
    --samsung-prev 2.1 --hynix-prev 3.4 --events "고용보고서" "FOMC 경계"
python3 similar_days.py midday --date 2026-12-08 [오전 특징...] --index-vs-open -1.47 --gap 0.9 \
    --morning-regime down --foreign-intraday -513 --institution-intraday 208.7
```

- 모르는 지표는 생략한다(null 처리).
- 일봉으로 계산하는 한국 특징은 인자로 받지 않고 스크립트가 `--date` 기준으로 계산한다.
- 출력은 사람이 읽는 카드 텍스트(위 형식) + 3-1의 한국 장 흐름 유사일 블록. 첫 줄에 `비슷한 날 N장 / 비교한 날 M일`을 쓴다. 0장이면 `비슷한 날 없음 (비교한 날 M일)` 한 줄.
- `--date`보다 같거나 늦은 날은 비교에서 뺀다(미래 정보 차단).
- 읽기만 하고 파일을 쓰지 않는다.

### 6. 프롬프트 변경

- 오전·정오 프롬프트 공통: 출력 `indicators`에 한국 칸을 추가한다. 오전 `kospi200_night_futures_pct`, `institution_net_buy_krw_bn`, `samsung_prev_pct`, `hynix_prev_pct`. 정오는 여기에 `foreign_intraday_krw_bn`, `institution_intraday_krw_bn`. 조사 목록(3절)에도 같은 항목을 넣는다. 못 찾으면 null.
- `docs/prompts/morning-analyst.md`: 지금 "history_table에서 비슷한 날 3–5개를 직접 골라"를 아래로 바꾼다.
  - 3단계(조사) 뒤에 스크립트를 실행해 카드를 읽는다.
  - 표본 수를 확신도에 반영한다. 카드 3장 미만이면 경험은 참고만 하고 확신도를 올리지 않는다. 과거 결과로 방향을 단정하지 않는다.
  - reasons에 "경험: 비슷한 날 N장 중 하락 K장, …" 한 줄과 "한국 장 흐름 유사일 M일: 상승 a·하락 b·횡보 c" 한 줄을 남긴다. 없으면 "없음".
- `docs/prompts/midday-analyst.md`: 같은 방식으로 midday 모드를 쓴다. 특징 값은 `context/midday.json`의 `market_now.index_vs_open_pct`와 `morning.decision_label`에서 얻는다.
- `history_table`은 앱에 그대로 둔다. 프롬프트에서 직접 고르라는 지시만 뺀다.

## 정한 것 (사용자 결정)

- 안 A(애널리스트가 검색 스크립트 실행).
- 모의·실전 경험을 모두 넣고, 카드에 [모의]/[실전]으로 구분한다. 같은 날은 한 장으로 합친다.
- 한국 시황 특징을 넣고 가중치를 미국과 같거나 더 높게 둔다.
- KOSPI200 일봉 1년치로 "한국 장 흐름 유사일"도 함께 보여 준다.

## 내가 정한 것 (바꿔도 됨)

- 카드를 따로 저장하지 않고 일지·회고에서 매번 만든다.
- 특징·가중치·거리 기준·이벤트 키워드 기본값(3절).
- 설정 파일을 `settings.json`과 분리한다.
- 출력은 JSON이 아닌 카드 텍스트. 애널리스트가 바로 읽는 용도라서다.
- 두 모드 일지가 다 있는 날의 판단·실제 장 유형은 모의 일지에서 읽는다(판단 파일이 같아 값이 같다). 한쪽만 있으면 그쪽.
- 프롬프트에 한국 지표 칸 추가(앱 코드 변경 없이 원본 판단 파일에서 읽음). 과거 날은 이 칸이 null이라 null 규칙대로 빠진다.
- 여러 모델 지표는 중앙값.
- 스크립트에 `--data <폴더>`(기본: 위 데이터 폴더)를 둬서 테스트가 임시 폴더를 쓸 수 있게 한다.
- 쉬는 판단이었던 날도 실제 장 유형이 있으면 카드에 넣는다(거래: 없음). "쉬었는데 어떤 장이었나"도 경험이다.

## 구현자에게 맡기는 것

- 카드 텍스트의 세부 문구, 표준편차 계산 방식(모집단/표본).
- 테스트: 기존 `test_kis_history.py`처럼 unittest. 임시 데이터 폴더로 일지·회고를 만들어 거리·필터·합치기·0장 출력을 검증한다.
- 자동화 설정은 바꾸지 않는다(프롬프트가 메인 체크아웃의 파일을 읽으므로 머지 후 적용된다).
