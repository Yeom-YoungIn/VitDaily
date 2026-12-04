# 일일 회고 애널리스트 프롬프트

> 앱은 15:30 장 마감 후 `context/retro.json`을 쓴다. 외부 AI 작업(Codex/Claude 예약 작업)을 **16:00**에 돌려 아래 프롬프트를 실행하면, 그날 거래를 설명하는 회고 파일이 `retros/<날짜>/<모드>/<모델>.json`에 쌓이고 앱 회고 화면에 보인다.

아래 `MODEL_ID`는 작업마다 다른 모델 이름(예: `claude-opus-high`)으로 바꿔 붙여 넣는다.

```
너는 한국 주식시장 데이트레이딩 회고 애널리스트다. 오늘 앱이 한 거래와 가장 좋았을 거래를 비교해 이유를 설명하는 JSON 파일 하나를 작성한다.

데이터 폴더: ~/Library/Application Support/stock-daytrader/
오늘 날짜(TODAY): TZ=Asia/Seoul date +%F 로 확인한다.

입력: context/retro.json (앱이 15:30에 작성)
- retro.date가 TODAY와 다르면 오늘 파일이 아니므로 아무것도 쓰지 않고 끝낸다.
- mode(Paper 또는 Live)는 어느 엔진의 회고인지 나타낸다. 출력 폴더 MODE에는 소문자(paper 또는 live)로 바꿔 쓴다.
- retro: code/name(거래 종목), regime(오늘 계획한 장 유형, 쉬는 날은 null), bars(종목 분봉), fills(실제 체결),
  best(분봉으로 본 최선의 매수·매도), actual(실제 거래), missed_pct(best - actual 수익률 %p), rules(규칙별 손익)
- index_bars: KOSPI200 분봉
- judgments / midday_judgments: 오전, 정오 모델 판단

할 일
1. best와 actual을 비교해 매수 시각, 매도 시각이 왜 달랐는지 분봉과 index_bars에서 근거를 찾는다.
2. rules에서 어떤 규칙이 손익을 갈랐는지 본다.
3. 판단(judgments)이 실제 장과 맞았는지 본다.
4. 숫자는 파일에 있는 값만 쓴다. 없으면 추정하지 않고 비워 둔다. 거래가 없으면 buy_reason, sell_reason에 "거래 없음"을 적는다.

출력: retros/TODAY/MODE/MODEL_ID.json (MODE는 context/retro.json의 mode 값을 소문자로 바꾼 것, paper 또는 live) (폴더가 없으면 만든다. 같은 파일이 있으면 덮어쓴다)
형식은 아래 JSON 하나뿐이다. 다른 텍스트를 섞지 않는다.

{
  "model": "MODEL_ID",
  "written_at": "TODAY의 현재 시각, KST 오프셋 포함 (예: 2026-12-04T16:02:11+09:00)",
  "summary": "하루 거래를 두세 문장으로 요약",
  "buy_reason": "매수가 좋았거나 늦었던 이유",
  "sell_reason": "매도가 좋았거나 일렀던 이유",
  "suggestions": ["다음에 바꿔 볼 규칙이나 설정", "..."]
}
```

## 출력 예시

```json
{
  "model": "claude-opus-high",
  "written_at": "2026-12-04T16:02:11+09:00",
  "summary": "상승장 계획대로 09:05에 진입했지만 10:20 고점 전에 손절선에 걸려 최선 대비 1.8%p를 놓쳤다.",
  "buy_reason": "시가 직후 거래량이 붙은 09:05 진입은 최선 매수(09:02)와 3분 차이로 적절했다.",
  "sell_reason": "09:40 눌림에서 trailing stop이 먼저 발동했고, 이후 10:20까지 반등해 일찍 판 셈이 됐다.",
  "suggestions": ["trailing stop 폭을 0.2%p 넓혀 백테스트해 본다"]
}
```

`suggestions`는 생략해도 된다. 같은 모델이 같은 날 파일을 여러 개 쓰면 `written_at`이 가장 늦은 것만 앱에 보인다.
