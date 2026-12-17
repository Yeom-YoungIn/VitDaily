# 국장 야간 보유분 아침 매도 — 구현 계획

- 설계: `docs/superpowers/specs/2026-12-17-overnight-carry-design.md` (12/17 승인)
- 범위: 아침 시가 매도, 손익 구분. 야간 매수(15:20 주문)는 다음 작업이라, 이번 변경 뒤에도 `overnight` 기록을 쓰는 코드가 없다. 실전 동작은 바뀌지 않는다(기록이 없으면 지금과 같다).

## 프로젝트 설정 (이 작업에서 쓰는 것)

| 키 | 값 |
| --- | --- |
| 작업 위치 | `worktree` 스킬로 새 워크트리, 브랜치 `feature/stock-daytrader/overnight-carry` |
| 테스트(좁게) | `cargo test --manifest-path apps/stock-daytrader/src-tauri/Cargo.toml overnight` |
| 테스트(전체) | `cargo test --manifest-path apps/stock-daytrader/src-tauri/Cargo.toml` |
| 빌드 · 타입 검사 | `cargo build --manifest-path …` + `npm run build`(프런트 타입이 일지 필드를 쓰면) |
| 린트 | `cargo clippy --manifest-path … -- -D warnings` |
| 테스트 커밋 정책 | 이 저장소는 파일 안 `#[cfg(test)]` 테스트를 커밋해 왔다 → 새 테스트도 남긴다 |
| 스키마 | DB 없음. 일지 JSON에 선택 필드 추가(`serde(default)`), 마이그레이션 불필요 |

## 조사로 확인한 사실 (계획의 근거)

- 국장 매도는 설정과 관계없이 항상 `market_sell`이다(`runtime.rs` `execute`). 동시호가 시장가 매도에 주문 코드 변경이 필요 없다.
- 세션은 `issue()`로 대기 주문을 하나만 갖고, 대기 중이면 `sell_carry`를 다시 내지 않는다. 08:50 주문을 이 경로로 내면 중복 매도가 막힌다.
- 시작 순서: 계좌 조회 → `adopt_holding` → 일지 저장 → `fills_baseline` → 틱(09:00부터). 아침 매도는 `fills_baseline` **뒤**에 내야 체결이 기준선에 묻히지 않는다.
- 미체결 처리: `check_pending`이 `pending_ticks`(지금 3) 틱 뒤 취소하고, 다음 틱에 `sell_carry`가 다시 판다. 설계의 실패 경로가 이미 있다.
- **설계에 없던 영향:** 대시보드(`dashboard.rs:242`)와 명령(`commands.rs:76`)이 하루 손익을 `realized + carryover`로 합친다. 야간 손익을 새 필드로 빼면 이 두 곳에 더하지 않을 경우 화면의 하루 손익에서 빠진다. → 두 곳에 `overnight_pnl_krw`를 더한다.
- 일지 병합(`journal.rs:213` 재시작 합치기, `runtime.rs:2089~2095` 저장 병합)에도 새 필드를 넣어야 재시작 때 값이 사라지지 않는다.

## 설계에서 줄인 것 (확인 부탁)

- 설계는 "기록 수량까지는 야간, 넘는 수량은 이월 손익"으로 나눠 적게 했다. 그런데 야간 매수는 데이트레이딩 정리가 끝난(`flat`) 뒤에만 하므로, 다음 날 계좌 수량이 기록보다 많은 경우는 사실상 생기지 않는다.
- 그래서 **계좌 수량 = 기록 수량일 때만 야간분**으로 보고 손익 전체를 `overnight_pnl_krw`로 적는다. 다르면 알림을 남기고 지금처럼 일반 이월분으로 처리한다. 수량을 나누는 코드가 필요 없어진다.

## 단계

### 1. 워크트리
- `worktree` 스킬로 생성한다.

### 2. 일지 필드 (journal.rs)
- `OvernightBuy { code: String, qty: u64, avg_price: f64 }`
- `DayRecord.overnight: Option<OvernightBuy>`와 `DayRecord.overnight_pnl_krw: f64`. 둘 다 `serde(default)`이고, 기록이 없으면 직렬화를 생략한다.
- 직전 거래일 기록 찾기: `last_overnight(dir, date) -> Option<OvernightBuy>`. 날짜를 하루씩 거슬러 `load_day`로 읽는다. 일지 파일이 있는 첫 날만 보고, 최대 10일까지 본다(연휴). 읽기 오류는 `None`과 로그로 처리한다.
  - shortcut: 10일 넘는 휴장은 보지 않는다. 그런 연휴가 생기면 휴장일 API로 바꾼다.
- 재시작 병합(`journal.rs:213`)에서 `overnight_pnl_krw`를 더한다.

### 3. RED — 실패하는 테스트 두 개 (runtime.rs 테스트 모듈)
기존 `carry_broker()`와 `Day` 하네스를 쓴다. 각 테스트 전에 직전 거래일 일지에 `overnight { 122630, 10, 9_000 }`을 써 둔다.

1. **정상** `overnight_carry_sold_before_open`
   - 매도 주문 시각이 09:00 전이다(FakeBroker가 주문 시각을 기록하면 그 값, 없으면 주문 접수 이벤트 시각).
   - 일지 `overnight_pnl_krw ≠ 0`, `carryover_pnl_krw == 0`
   - 체결의 `exit_reasons`가 `Overnight`다.
2. **대표 실패** `overnight_unfilled_falls_back_to_carry_sell`
   - 첫 매도가 체결되지 않게 한다(`fail_next_sells` 또는 체결 지연).
   - 09:00 이후 이월 경로로 10주가 팔리고, 손익은 여전히 `overnight_pnl_krw`에 적힌다.

컴파일되도록 필드·함수 시그니처를 먼저 넣고, **단언 실패로 빨간불을 본 뒤** 4단계로 간다.

### 4. GREEN — 구현
- `risk.rs`: `ExitReason::Overnight`
- `session.rs`
  - `mark_overnight()`: 이월분을 야간분으로 표시한다(`carry_reason = Overnight`).
  - `sell_carry()`가 그 사유로 매도를 낸다.
  - `sell_carry_now() -> Vec<Action>`: 대기 주문이 없을 때만 이월 매도를 낸다. 장 시작 전 호출용이다.
  - 손익은 지금처럼 `carry_pnl`에 쌓인다.
- `runtime.rs` 시작부
  - `pick_carry` 결과와 `last_overnight`를 비교한다. 코드·수량이 같으면 `mark_overnight`, 다르면 알림만 남긴다.
  - `fills_baseline` 뒤, 첫 틱 전에 `first < market.open()`이면 `execute(session.sell_carry_now())`를 호출한다.
  - 일지 저장 때 야간분이면 `carryover_pnl` 값을 `overnight_pnl_krw`로 옮겨 적고 `carryover_pnl_krw`는 0으로 둔다.
  - 저장 병합 코드(2089~2095)에 새 필드를 넣는다.
- `dashboard.rs:242`, `commands.rs:76`: 하루 손익에 `overnight_pnl_krw`를 더한다.
- 프런트 타입(`src/`)이 일지를 그대로 받으면 선택 필드를 추가한다. 화면 표시는 범위 밖이다.

### 5. 검증
- 좁게 → 전체 테스트 → `cargo build` → `cargo clippy -D warnings` → 필요하면 `npm run build`
- 실패하면 원인을 특정한 뒤 고친다. 같은 수정을 두 번 반복하게 되면 멈추고 보고한다.

### 6. REFACTOR 〔게이트〕
- 이번 diff 안에서만 정리한다(`sell_carry_now` 대신 기존 메서드 재사용이 되는지 등). 정리한 뒤 5단계를 다시 돈다.

### 7. 수동 검증 · 리뷰 · 보고 〔게이트〕
- 실전 확인은 야간 매수가 생긴 뒤에만 가능하다. 이번에는 기존 실전 일지 하나를 복사해 `overnight`을 넣은 사본으로 앱 없이 로드·병합 테스트만 한다.
- 이번 diff 범위로 `/code-review`를 받고, 지적마다 실제로 도달 가능한 경로인지 확인한다.
- 커밋하지 않고 보고한 뒤 멈춘다.
- 모듈 문서(`docs/modules/stock-daytrader/strategy.md`의 이월분 항목)와 Notion SDT-DEC-45 "구현 전 확인 3번"을 함께 갱신한다(CLAUDE.md 규칙 5).

## 범위 밖 (적기만)

- 야간 매수: 15:15 이후 진입 차단 해제, 15:22 지정가 매수, 변동성 수량, `overnight` 기록 쓰기, `flat`·`finish` 알림에서 야간분 제외
- 하루 손실 한도 2%에 야간 손익을 넣을지(사용자 결정)
- 화면에 야간 손익 표시
