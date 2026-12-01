# Stock Daytrader

KOSPI200 ETF 데이트레이딩 데스크톱 앱 (Tauri 2 + Rust + React). 장 전 모델 판단(JSON)을 투표로 모아 매매 계획을 세우고, 한국투자증권(KIS) API로 주문한다.

## 실행

```sh
npm install
npm run tauri dev      # 개발 실행
npm run tauri build    # 앱 번들 빌드
cd src-tauri && cargo test
```

모드(모의/실전)와 자격증명은 앱 시작 때만 읽는다. 바꾼 뒤에는 앱을 재시작한다.

## KIS 모의 자격증명 등록

1. 설정 화면에서 모드를 `Paper`로 둔다.
2. 같은 화면의 "KIS 자격증명"에 앱 키, 앱 시크릿, 계좌번호(`12345678-01` 형식)를 넣고 저장한다. 값은 macOS 키체인(서비스 `stock-daytrader`, 항목 `app_key` · `app_secret` · `account_no`)에만 저장되고 로그에 남지 않는다.
3. 앱을 재시작한다. 자격증명이 없으면 자동매매 루프가 시작되지 않고 알림이 뜬다.

일일 매수 예산(`daily_budget_krw`)이 0이면 거래하지 않는다. 설정 화면에서 정한다.

## 데이터 폴더

`~/Library/Application Support/stock-daytrader/`

| 경로 | 내용 |
| --- | --- |
| `settings.json` | 설정 (모드, 예산, 시각, 위험 한도, 종목 매핑) |
| `state.json` | 월 정지 여부, 월 기준 평가액, 오늘 중지 기록 |
| `judgments/<날짜>/<모델>.json` | Orca 자동화가 쓰는 장 판단 |
| `context/latest.json` | 앱이 장 마감 후 쓰는 판단용 컨텍스트 |
| `journal/<날짜>.json` | 일별 매매 일지 |
| `bars/<날짜>/<코드>.json`, `kospi200.json` | 당일 분봉 |
| `kis_token.json` | KIS 접근 토큰 캐시 (권한 0600) |

## Orca 자동화 등록

모델마다 자동화를 하나씩 만든다.

- 프롬프트: `orca/judgment-prompt.md`의 `---` 아래 본문. 첫 줄 `MODEL_ID`만 모델별로 바꾼다.
- 일정: 평일 08:20. 판단 마감은 08:45이고, 늦게 쓴 파일은 앱이 무시한다. 앱은 08:50에 판단을 모아 계획을 알린다.
- 워크스페이스는 새로운 실행, 세션은 새로 시작, 웹 검색 권한이 필요하다.
- 출력은 `judgments/<오늘>/<MODEL_ID>.json`.

## 비정상 종료 시 자동 재시작 (launchd)

앱을 `/Applications/Stock Daytrader.app`에 설치한 뒤 실행한다.

```sh
cp launchd/kr.stock-daytrader.plist ~/Library/LaunchAgents/
launchctl bootstrap gui/$UID ~/Library/LaunchAgents/kr.stock-daytrader.plist
```

해제는 `launchctl bootout gui/$UID/kr.stock-daytrader`.

## 모의 5일 운영 체크리스트

자격증명과 Orca가 필요해 사람이 직접 확인한다. 모드는 `Paper`, 예산은 소액으로 시작한다.

- [ ] 1. Orca 자동화 1개를 수동 실행한다. `judgments/<오늘>/<모델>.json`이 생기고, 앱 로그에 `판단 수집: N개 [모델ID, ...]` 줄이 뜨고 해당 모델ID가 들어 있는지 확인한다. 08:50 계획 알림에도 반영된다.
- [ ] 2. 모의 모드로 1거래일을 무인 운영한다. 아래를 확인한다.
  - [ ] 08:50 계획 알림
  - [ ] 매수 체결
  - [ ] 15:15 전량 정리
  - [ ] 15:30 `journal/<날짜>.json`과 `context/latest.json` 생성
  - [ ] 대시보드에 그날의 수익 행 표시
- [ ] 3. 장중에 대시보드의 "오늘 중지"를 1회 눌러, 전량 매도와 당일 종료(일지 `exit_reason: UserStop`, 대시보드 "사용자 중지")를 확인한다.
- [ ] 4. `kis_token.json`이 생겼는지, 분봉·지수·잔고 조회 중 error/warn 로그 줄이 없는지 확인한다. 로그는 `tauri dev`의 터미널 출력과 `~/Library/Logs/kr.stock-daytrader/`에 남는다.
- [ ] 5. 아래 "미검증 가정"을 로그로 확인해 결과를 기록한다.
- [ ] 6. 5거래일 동안 일지가 쌓이고, 월·일 손실 한도와 알림이 의도대로 동작하는지 본다.

## 실전 전환 전 확인 사항

오프라인에서 검증하지 못한 KIS 가정이다. 모의 운영 중 확인하고, 틀리면 실전 전에 고친다.

- 모의에는 지수 분봉 API가 없어 지수 일봉의 오늘 행을 09:00 봉 하나로 대신 쓴다. 이 행이 장중에 갱신되는지 확인한다. 갱신되지 않으면 무효화 판정과 실제 장 유형 채점이 동작하지 않는다.
- 미체결 주문 취소는 주문수량 0 + 잔량 전부(`QTY_ALL_ORD_YN=Y`)로 보낸다. 모의에서 받아들여지는지 확인한다.
- 호출 한도 초과 때 KIS가 돌려주는 HTTP 상태 코드를 확인한다. 500이면 주문 결과 불명으로 처리되어 그날 추가 매수가 막힌다.
- 모의에는 휴장일 조회 API가 없어 주말만 걸러낸다. 평일 휴장일에는 분봉이 오지 않아 주문이 나가지 않는지 확인한다.
- 첫 지수 분봉 시각이 진입 시작 시각보다 앞서는지 확인한다. 아니면 무효화 판정과 채점이 꺼진다.
- 응답 헤더 `tr_cont` 이름이 맞는지(페이지 조회) 확인한다.
- 시장가 매수 때 KIS가 상한가 기준으로 주문 가능 현금을 잡는지 확인한다. 그렇다면 하루 투입금이 주문 가능 현금보다 충분히 작아야 매수가 거부되지 않는다.
- 레버리지·인버스 2X 상품은 실전 매수에 사전교육 이수와 기본예탁금 요건이 있다. 모의에서는 드러나지 않으므로, 실전 계좌가 요건을 충족하는지 먼저 확인한다.
