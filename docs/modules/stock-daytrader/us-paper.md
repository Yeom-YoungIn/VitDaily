# 미장·비트코인 ETF 모의

`apps/stock-daytrader/src-tauri/src/paper_toss.rs` · 최종 갱신 2026-12-15

## API

### GET /api/v1/prices · GET /api/v1/candles · GET /api/v1/market-calendar/US

- 토스 시세 전용 클라이언트의 허용 경로 전부 — 계좌·주문·체결 조회 불가
- 인증은 실전과 동일한 `TossAuth`·토큰 잠금·`toss_token.json` 공유, 401이면 실전과 같이 한 번 폐기 후 재발급(이미 무효인 토큰이라 실전에 영향 없음)
- ETF 판단 지표는 실전과 같은 업비트 공개 KRW-BTC 분봉 사용

## 기획

- 두 엔진 기본 꺼짐, 하루 투입금 0달러 — 기존 설정에서 새 가상 계좌 항목 누락 시 숨은 활성화 값 무시
- 엔진별 `engines.paper.mapping` 기본값은 미장 TQQQ/SQQQ/QQQ, ETF BITX/SBIT — 미장 지수 대용은 `us.paper_index_code` 기본 QQQ
- `us_paper`·`btc_us_paper`별 시작 1,000달러, 매수·매도 수수료율 각각 0.001 — 시작액은 장부가 없을 때만 적용
- 실전의 정수 주 지정가·소수점 주문 및 정리 시각 적용, 지정가 충족 여부와 무관하게 토스 현재가로 즉시 체결
- `us/paper/`·`btc-us/paper/`별 `paper_ledger.json`·상태·일지 분리, 월 손실 한도는 가상 현금과 보유분 평가액 합계 기준
- 시장별 judgments 공유, context 작성은 업비트 모의와 같은 실전 우선 규칙
- 알림 접두어 `[미장 모의]`·`[비트코인 ETF 모의]` 적용, Slack은 실전 전용

## TODO · 이슈

- 엔진별 요청·재시도는 독립 실행, 동일 토스 키의 외부 호출 한도와 토큰 갱신 잠금은 공유
