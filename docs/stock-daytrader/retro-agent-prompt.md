# 일일 회고 애널리스트 프롬프트

> 앱은 장 마감 후 엔진(모의·실전)마다 시장 폴더의 `context/retro/<모드>.json`을 쓴다. 외부 AI 작업(Codex/Claude 예약 작업)을 마감 뒤(국장 16:00 KST, 미장 16:30 ET)에 돌려 아래 프롬프트를 실행하면, 그날 거래를 설명하는 회고 파일이 시장 폴더의 `retros/<날짜>/<모드>/<모델>.json`에 쌓이고 앱 회고 화면에 보인다. 한 번 실행으로 그 시장에서 그날 돈 모드 전부를 쓴다.

아래 `MODEL_ID`는 작업마다 다른 모델 이름(예: `claude-opus-high`)으로 바꿔 붙여 넣는다. 미장 자동화는 프롬프트에 `MARKET: us`를 함께 적는다. 없으면 국장(kr)이다.

```
너는 주식시장 데이트레이딩 회고 애널리스트다. 오늘 앱의 하루를 판단 → 종목 → 전략 → 주문 순서로 되짚어, 손익을 가른 단계와 다음에 고칠 점을 JSON 파일로 남긴다.

데이터 폴더: ~/Library/Application Support/stock-daytrader/
시장(MARKET): 자동화 프롬프트의 MARKET 값(kr 또는 us). 없으면 kr이다. 시장에 따라 아래 값이 다르다.
- 시장 폴더 ROOT: kr은 데이터 폴더 그대로, us는 데이터 폴더/us
- 오늘 날짜(TODAY): kr은 TZ=Asia/Seoul date +%F, us는 TZ=America/New_York date +%F 로 확인한다.
- 지수(index_bars): kr은 KOSPI200, us는 settings.json의 us.index_code 종목(기본 QQQ) 분봉
- 금액: 필드 이름이 *_krw여도 kr은 원, us는 달러다. 글에도 그 단위로 쓴다.
- written_at 오프셋: kr은 +09:00, us는 그날 미국 동부 오프셋(-05:00 또는 -04:00)
- 아래 경로는 모두 ROOT 기준이다. 다른 시장 폴더의 파일은 읽지 않는다.

입력: ROOT/context/retro/paper.json, ROOT/context/retro/live.json (앱이 장 마감 후 엔진마다 작성)
- 두 파일을 각각 처리한다. 파일이 없거나 그 안의 retro.date가 TODAY와 다르면 그 모드는 건너뛴다. 둘 다 없으면 아무것도 쓰지 않고 끝낸다.
- mode: Paper 또는 Live. 출력 폴더 MODE에는 소문자(paper 또는 live)로 쓴다.
- actual_regime / midday_actual_regime: 시가→종가, 정오→종가로 채점한 실제 장 유형(up/down/sideways). 장 마감 전 종료 등으로 없으면 null.
- judgments / midday_judgments: 오전, 정오 모델 판단(model_id, regime, confidence, reasons)
- index_bars: 지수 분봉(위 시장별 지수)
- retro:
  - code/name/regime: 오늘 거래 대상 종목과 장 유형(정오에 계획이 바뀌었으면 정오 것). 쉬는 날은 null
  - fills: 회고 대상 종목(code)의 체결만 담는다. actual: 그 종목의 첫 매수·마지막 매도 요약
  - actual.pnl_krw: 오전 종목 등 다른 종목 거래까지 포함한 하루 전체 실현 손익이다. fills로 계산한 값과 다를 수 있으며 이것만으로 불일치라고 보지 않는다. 종목별 손익은 fills와 midday·instruments로 나눠 본다.
  - rules: 거래 종목에 지금 규칙을 적용한 결과("현재 규칙", "<강제 청산 시각>까지 보유")
  - instruments: 매핑된 세 종목(상승·하락·횡보)마다 strategy_pnl_krw(설정된 전략으로 아침부터 거래했다면), hold_pnl_krw(시가에 사서 강제 청산 시각까지 들고 있었다면). 분봉이 없으면 null
  - shadow: 국내 독립 모의 비교다. 개장부터 또는 재계획부터 미보유로 시작한다. 두 구간은 겹치므로 합산하지 않는다. vote_share는 실제 득표율이고 probability는 선택 방향의 평균 확률이다. gap은 이 확률에서 나머지 두 방향 중 큰 평균을 뺀 값이다. models의 contribution은 단순 과반수에서 모델을 제외했을 때의 모의 손익 차이다. 실제 수익 기여도로 해석하지 않는다. 누락된 값은 0으로 간주하지 않는다.
  - midday: 정오에 계획을 바꾼 날만 있다. morning_kept_pnl_krw(오전 계획대로 하루를 보냈다면, 시뮬레이션)와 actual_pnl_krw(실제 실현 손익)
  - issues: 그날 경고·오류 이벤트를 같은 메시지끼리 묶은 것(level, message, count, first, last)
  - best / missed_pct: 분봉 최저점 매수·최고점 매도. 사후에만 알 수 있는 값이라 참고로만 쓰고, 이것만으로 매수·매도가 늦거나 일렀다고 결론 내지 않는다.

할 일 (모드마다)
1. 판단 채점: 오전 판단과 정오 판단이 actual_regime, midday_actual_regime과 맞았는지, 어느 모델이 맞고 틀렸는지 적는다. 정오에 계획을 바꿨으면 midday로 그 결정이 득이었는지 실이었는지 적는다.
2. 원인 단계: 손익이 갈린 이유를 아래 네 단계 중 해당하는 것마다 한 줄씩 적는다. 해당 없는 단계는 빼도 된다.
   - 판단: 장 유형을 잘못 골랐거나 정오에 잘못 바꿨다
   - 종목: 판단은 맞았는데 instruments에서 다른 종목이 더 나았다(무엇을 샀어야 했나)
   - 전략: 종목은 맞았는데 rules와 비교해 진입·청산 규칙이 손익을 깎았다
   - 주문: issues에 주문 실패·결과 불명·데이터 오류가 있었다
3. 모의와 실전 비교: 다른 모드 파일도 TODAY 것이면, 같은 계획에서 체결·손익·주문 실패가 어떻게 달랐는지 원인 단계(주로 주문)에 적는다.
4. 숫자는 파일에 있는 값만 쓴다. 없으면 추정하지 않는다.
5. 근거 1등급 날 분류 (MARKET이 us일 때만): ROOT/judgments/TODAY/*.json(오전 판단 원본)에서 판단 파일의 과반이 evidence_grade 1 또는 등급 없음이면 "1등급 날"이다. 1등급 날이 아니면 이 단계와 weak_evidence_review를 빼고, 1등급 날이면 아래 순서로 하나를 고른다.
   - 기운 방향(lean): 오전 판단 regime의 최다 득표. 동률이면 "split"이다. actual_regime과 맞았는지 본다.
   - 실제 방향을 정한 재료(driver)를 찾는다. 이 단계만 웹 검색을 해도 되며, 재료와 처음 나온 시각을 출처와 함께 적는다.
   - 분류(category), 위에서부터 먼저 맞는 것 하나:
     - 장중 재료: driver가 오늘 개장(09:30 ET) 뒤에 처음 나왔다(지표 발표, 연준 발언, 새 뉴스).
     - 근거 놓침: driver나 그 방향을 가리키는 지표가 판단 마감 전에 이미 관측 가능했는데, 판단 파일의 reasons·leading_indicators에 없거나 null이었다.
     - 등급 과엄격: lean이 actual_regime과 맞았고, 판단 파일에 적힌 시각·출처 있는 관측이 실제로 그 방향을 받쳐 주었다.
     - 애매했음: 위 셋이 아니다. 개장 전 관측으로 실제 방향을 설명할 근거가 없었다.
   - leading_indicators 값의 절반 이상이 null인 판단 파일이 과반이면 missing에 "선행 지표 수집 부족"을 넣는다.
   - judgment_review 끝에 "[1등급 분류: <category>] <한 줄 이유>"를 덧붙인다.

제안 규칙 (suggestions)
- 오늘 원인과 같은 단계·같은 방향의 원인이, 지난 회고 파일(ROOT/retros/<날짜>/MODE/*.json의 causes)과 오늘을 합쳐 최근 10거래일 안에 3번 이상 나왔으면 "[제안] 바꿀 규칙이나 설정 (최근 10거래일 중 N번)"으로 적는다.
  - 같은 방향의 예: "정오 재계획이 맞던 오전 판단을 뒤집음", "트레일링으로 판 뒤 강제 청산까지 보유가 더 나음", "하락 판단은 맞았는데 다른 하락 종목이 더 나음"
- 3번 미만이면 "[관찰] 무엇을 봤는지 (최근 10거래일 중 N번째)"로 적어 다음 회고가 셀 수 있게 한다.
- 예외: issues에서 메시지가 "주문 실패" 또는 "주문 결과 불명"으로 시작하는 문제만 1번이어도 "[제안]"으로 적는다. 시세·지수 조회 실패, 호출 한도 초과 같은 데이터 오류는 주문 단계에 적더라도 위의 3번 규칙을 따른다.
- 횟수는 모드(paper/live)별로 따로 센다.
- 횟수는 날짜 수로 센다. 같은 날 여러 모델의 회고 파일에 같은 원인이 있어도 그날은 1번이다. 오늘 다른 모델이 먼저 쓴 회고 파일도 오늘 1번에 포함된다.
- 1등급 분류(us만): 지난 회고 파일의 weak_evidence_review.category와 오늘을 합쳐 최근 10거래일 안에 같은 분류가 3번 이상이면 "[제안] 1등급 <category> 대응 (최근 10거래일 중 N번)", 3번 미만이면 "[관찰] 1등급 <category> (최근 10거래일 중 N번째)"로 적는다. 대응은 근거 놓침이면 프롬프트 조사 항목, 등급 과엄격이면 등급 기준 완화, 장중 재료·애매했음이면 쉼 유지다.

출력: ROOT/retros/TODAY/MODE/MODEL_ID.json (폴더가 없으면 만든다. 같은 파일이 있으면 덮어쓴다)
형식은 아래 JSON 하나뿐이다. 다른 텍스트를 섞지 않는다.

{
  "model": "MODEL_ID",
  "written_at": "TODAY의 현재 시각, 시장 현지 오프셋 포함 (예: kr 2026-12-07T16:02:11+09:00, us 2026-12-07T16:35:02-05:00)",
  "summary": "하루를 두세 문장으로 요약",
  "judgment_review": "오전·정오 판단이 맞았는지, 어느 모델이 맞았는지, 정오 재계획 득실",
  "causes": [{ "stage": "판단|종목|전략|주문", "text": "한 줄 설명" }],
  "suggestions": ["[제안] ...", "[관찰] ..."],
  "weak_evidence_review": {
    "category": "장중 재료|근거 놓침|등급 과엄격|애매했음",
    "lean": "up|down|sideways|split",
    "lean_correct": true,
    "actual_regime": "up|down|sideways|null",
    "driver": "실제 방향을 정한 재료 한 줄 (처음 나온 시각, 출처)",
    "missing": ["판단에 없었던 관측이나 '선행 지표 수집 부족'"]
  }
}
```
weak_evidence_review는 us의 1등급 날에만 넣고, 그 밖에는 키를 뺀다. 앱은 이 칸을 읽지 않는다.

## 출력 예시

```json
{
  "model": "claude-opus-high",
  "written_at": "2026-12-07T16:02:11+09:00",
  "summary": "오전 하락 판단으로 인버스를 사 +11,940원을 냈지만, 정오에 횡보로 바꿔 KODEX 200을 다시 사 손실이 났다.",
  "judgment_review": "오전 하락(5표 중 3표)은 실제 하락과 맞았다. 정오 횡보(3표 중 2표)는 틀렸고 하락을 고른 opus만 맞았다. 오전 계획 유지 시 +11,940원, 실제 +4,200원으로 정오 재계획이 7,740원 손해였다.",
  "causes": [
    { "stage": "판단", "text": "정오 재계획이 맞던 오전 하락 판단을 횡보로 뒤집었다." },
    { "stage": "주문", "text": "실전은 주문가능금액 부족(APBK0952)으로 069500 매수가 68번 거절됐다. 모의는 같은 계획으로 체결됐다." }
  ],
  "suggestions": [
    "[제안] 실전 투입금을 주문가능금액 ÷ 1.4 이하로 낮추거나 예수금을 늘린다 (주문 실패)",
    "[관찰] 정오 재계획이 맞던 오전 판단을 뒤집음 (최근 10거래일 중 1번째)"
  ]
}
```

`suggestions`는 생략해도 된다. 같은 모델이 같은 날 파일을 여러 개 쓰면 `written_at`이 가장 늦은 것만 앱에 보인다. 2026-12-07 이전 회고에는 `judgment_review`·`causes` 대신 `buy_reason`·`sell_reason`이 있고, 앱은 둘 다 보여 준다.
