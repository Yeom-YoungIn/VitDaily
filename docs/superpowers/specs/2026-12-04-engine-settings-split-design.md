# 엔진별 종목·위험 설정 분리

## 왜
모의와 실전은 서로 영향을 주지 않는 별개 시스템이어야 한다. 지금은 settings.json의 `mapping`(장세별 종목·전략)과 `risk`(손절·트레일링·한도)를 두 엔진이 같이 쓴다. 그래서 모의를 실험하려고 값을 바꾸면 실전도 함께 바뀐다. 실전을 켜기 전에 둘을 나눠야 한다.

## 결정 (사용자 선택)
- 완전 분리: 엔진 설정마다 `mapping`과 `risk`를 따로 둔다. 국장(`engines.paper|live`)과 미장(`us.engines.paper|live`) 모두 같은 방식이다.
- 처음 읽을 때 지금 값을 두 엔진에 그대로 복사한다. 실전 시작 값은 모의와 같다.
- 시각(times), 투표(vote), 채점(scoring), 수수료(fee) 같은 나머지 설정은 공용으로 둔다.

## 접근
- **A. 완전 분리 (선택):** 공용 값이 남지 않아 한쪽만 바꿔도 다른 쪽은 그대로다.
- B. 실전만 덮어쓰기: 덮어쓰기를 비워 두면 모의를 바꿀 때 실전도 바뀐다. 분리 원칙과 맞지 않는다.

## 설계
- **저장 구조:** `EngineSettings`에 `mapping: Mapping`과 `risk: RiskSettings`를 추가한다.
- **최상위 필드:** 최상위 `Settings.mapping`과 `Settings.risk`는 저장하지 않는다(serde skip). 투영(아래)으로 채워지는 실행용 값으로만 남긴다.
  - 따라서 기존 코드의 `settings.mapping`·`settings.risk` 사용처는 그대로 둔다.
- **예전 파일 이전:** `load_settings`가 JSON 단계에서 처리한다.
  - 엔진 항목에 `mapping`이 없으면 국장은 최상위 `mapping`, 미장은 `us.mapping`을 복사한다.
  - 엔진 항목에 `risk`가 없으면 최상위 `risk`를 복사한다. 지금은 국장·미장이 같은 risk를 쓰기 때문이다.
  - 이전 후 `us.mapping`도 저장하지 않는다.
- **투영:** `Settings::for_engine(market, mode)`를 추가한다. `for_market` 결과의 `mapping`·`risk`를 해당 엔진 값으로 바꾼다.
  - 엔진 실행(runtime)과 엔진별 명령(거래 내역, 회고 등 mode를 받는 것)은 `for_engine`을 쓴다.
- **화면:** 설정 창의 종목 매핑과 위험 한도 섹션을 엔진별로 편집한다. 어느 엔진의 값인지 화면에 분명히 보인다.

## 반목표
한 엔진의 설정을 저장했는데 다른 엔진 값이 바뀌면 실패다. 이전 과정에서 기존 값이 사라져도 실패다.
