# 백테스트 확장 Implementation Plan

**Goal:** 백테스트의 근거 데이터를 매일 늘리고, 레버리지 배수와 슬리피지를 반영해 결과를 더 현실적으로 만든다.
**Context:**
- 과거 분봉은 `~/Library/Application Support/stock-daytrader/history/<date>/<code>.json`에 있다. 2025-11-26 ~ 2026-12-03, 252일, 069500·122630·114800·252670.
- 받은 날짜 목록은 `history/manifest.json`, 지수 일봉은 `history/kospi200_daily.json`에 있다.
- 백테스트 예제는 `src-tauri/examples/backtest.rs`, 하루 시뮬레이션은 `src-tauri/src/backtest.rs`의 `simulate_day`다.

## Global Constraints
- 커밋 금지. TDD(실패 확인 후 구현). 주석은 한 줄, 한국어. 정책 값은 settings(serde 기본값)에 둔다.
- 실제 앱 데이터는 테스트에서 건드리지 않는다. 스크립트를 실제로 돌리는 것은 사용자 확인 후 컨트롤러가 한다.
- 장중(평일 08:00–15:45 KST)에는 KIS를 호출하지 않는다. 앱과 같은 키라 호출 한도에 걸린다.

## Task A: 슬리피지와 배수 비교 (Rust)
- `config::Settings`에 `backtest_slippage_pct: f64`를 추가한다(serde 기본 0.05, 한쪽 체결당 %).
- `simulate_day(input, risk, times, fee_rate, slippage_pct)`: 매수 체결가는 ×(1+s/100), 매도 체결가는 ×(1−s/100)로 본다. 손익과 fills에 반영한다.
  - 호출부: `retro.rs`는 `settings.backtest_slippage_pct`를 넘긴다(회고의 "현재 규칙"도 같은 가정). `backtest.rs` 테스트는 0을, 예제는 설정값을 넘긴다.
- RED 테스트 `slippage_lowers_pnl`: 같은 하루를 s=0과 s=0.1로 돌리면 s=0.1 쪽 손익이 정확히 (매수가+매도가)×수량×0.001만큼 낮다(허용 오차 1원).
- 예제 `examples/backtest.rs`:
  - 장세별로 배수가 다른 종목을 모두 돌린다. 상승: 069500(1배)·122630(2배), 하락: 114800(1배)·252670(2배), 횡보: 069500.
  - 종목과 배수는 예제 안의 표로 둔다(상품 정보이므로 설정이 아니다).
  - CSV에 `종목,배수` 열과 `수익률%`(총손익/투입금/일수×100) 열을 추가한다.
  - 첫 줄 stderr에 슬리피지 가정을 출력한다.

## Task B: 분봉 이어 받기 스크립트 (Python, 표준 라이브러리만)
- `apps/stock-daytrader/scripts/kis_history.py`: 아래 스크립트를 옮겨 다듬는다.
  - 원본: `/private/tmp/claude-501/-Users-duaduddls15-dev-VitDaily-VitDaily/07493726-7097-4acc-8c2e-8807036781e9/scratchpad/kis_history.py`
  - 원본이 import하는 보조 스크립트: 같은 폴더의 `kis_probe.py`
- 키: 키체인 묶음 항목을 읽는다. 서비스 `stock-daytrader`, 계정 `paper`, 값은 JSON `{app_key, app_secret, account_no}`.
  - `security find-generic-password -s stock-daytrader -a paper -w`로 읽는다.
  - 값을 출력하거나 로그에 남기지 않는다.
  - 토큰은 앱의 `paper/kis_token.json` 캐시가 유효하면 그것을 쓴다(원본 방식 유지).
- 범위: manifest에 있는 날짜는 건너뛴다(원본의 375봉 이상 규칙 유지). 마지막 날짜 다음 날부터 오늘까지 받는다. 오늘은 15:45 이후에만 받는다.
- 종목: 069500·122630·114800·252670과, settings.json의 모든 엔진 mapping 종목(`engines.*.mapping`)의 합집합.
- `kospi200_daily.json`은 파일이 있어도 새 날짜를 덧붙인다.
- 장중 가드: 평일 08:00–15:45 KST이면 아무것도 호출하지 않고 종료 코드 2로 끝낸다. `--force`로만 넘긴다.
- `--dry-run`: 받을 날짜와 종목만 출력하고 호출하지 않는다.
- 자체 점검: 날짜 계산·가드·종목 합집합을 순수 함수로 두고 `python3 -m unittest`가 도는 작은 테스트 파일을 둔다(`scripts/test_kis_history.py`).
