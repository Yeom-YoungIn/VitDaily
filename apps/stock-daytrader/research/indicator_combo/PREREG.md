# 국장 일봉 지표 조합 탐색 사전 등록

작성일 2026-12-21. 탐색 1단계 실행 전 등록.

## 데이터

2026-12-21 18:48 KST에 KIS 모의 서버 일봉 `FHKST03010100` 조회를 시작했다. KRX 일봉(`D`)과 수정주가(`FID_ORG_ADJ_PRC=0`)를 요청했다. `~/Library/Application Support/stock-daytrader/research/daily_v/`에 종목별 날짜순 OHLC·거래량·거래대금을 저장했다. [KIS 기간별 시세 공식 예제](https://github.com/koreainvestment/open-trading-api/blob/main/examples_llm/domestic_stock/inquire_daily_itemchartprice/inquire_daily_itemchartprice.py)

| 종목 | 행 수 | 첫 날짜 | 마지막 날짜 | 거래량 양수 |
| --- | ---: | --- | --- | ---: |
| 069500 | 4,198 | 2009-12-01 | 2026-12-21 | 4,198/4,198 (100%) |
| 114800 | 4,198 | 2009-12-01 | 2026-12-21 | 4,198/4,198 (100%) |

기존 `research/daily/`와 공통인 4,175일 중 두 종목 모두 4,174일의 종가가 정확히 같다. 신규/기존 비율은 2010-01-04부터 2026-12-16까지 1이며, 공통 마지막 날인 2026-12-17에만 069500은 1.00400501(80,220원/79,900원), 114800은 0.99611500(1,282원/1,287원)이다. 공통 전 기간에 걸친 단일 배율은 관측되지 않았다. 2010-01-04의 069500 시가는 양쪽 모두 16,870원이다. 12월 17일 차이의 원인은 확인되지 않았다. 연구 입력은 새로 수집한 수정주가 일봉으로 통일한다.

지표는 069500 일봉으로만 계산한다. 1·2단계는 각 단계 종료일 이후의 행을 먼저 자른다. 조건은 장 시작 전에 D-1 거래일 종가까지의 값으로 판단한다. 지표 준비 중 또는 분모가 0이라 값이 비어 있으면 그 값을 참조하는 조건은 거짓이다. KOSPI200 ±0.5% 장세 라벨은 결과 보고에만 쓴다.

## 지표와 파라미터

원본 화면의 증권사 및 기본 설정을 확인할 수 없어 **계획 값 사용**. 공개 증권사 도움말에서 확인한 산식과 계획서에 정해지지 않은 산식·파라미터는 아래와 같이 고정했다. 기간은 거래일 단위다. [키움증권 AB Ratio](https://download.kiwoom.com/hero4_help_new/guide-37.htm), [키움증권 NCO](https://download.kiwoom.com/hero4_help_new/guide-51.htm), [키움증권 Sonar](https://download.kiwoom.com/hero4_help_new/guide-26.htm), [미래에셋증권 종합차트](https://securities.miraeasset.com/kairos/0520.htm), [iM증권 RVI](https://www.imfnsec.com/systemtrade/st02090804view08.jsp), [한국투자증권 비교차트](https://securities.koreainvestment.com/pro_help/0311.html)

| ID 접두사 | 지표 | 기간 및 산식 |
| --- | --- | --- |
| `ribbon` | 그물망 | 종가 단순이평 5~14일 10개, 최댓값·최솟값 및 두 값의 중간선 |
| `volume_profile` | 매물대 | 최근 60일 종가 범위를 10등분해 일봉 거래량을 각 종가 구간에 합산. 종가 위·아래에서 각각 거래량이 가장 큰 유효 구간의 중심을 저항·지지로 사용하며 동률이면 낮은 구간을 선택 |
| `bollinger` | 볼린저밴드 | 종가 단순이평 20일 ± 모집단 표준편차 2배 |
| `ma` | 이동평균선 | 종가 단순이평 5·10·20·60·120일. 20·120일 교차와 다섯 이평의 정배열·역배열 |
| `ichimoku` | 일목균형표 | 전환·기준·선행 B 9·26·52일. 26일 앞에 표시되는 구름을 그날에 이미 표시된 선행 A·B 값으로 평가 |
| `pivot` | 피봇 | 전일 고·저·종 평균 P, S1 = 2P − 전일 고가, R1 = 2P − 전일 저가. 해당 가격대 대비 절대 거리(%) |
| `envelopes` | Envelopes | 종가 단순이평 20일 ± 6% |
| `sar` | Parabolic SAR | 가속계수 시작·증분 0.02, 최대 0.2 |
| `price_channel` | Price Channels | 지표 행 직전 20일의 최고가·최저가 및 중간선 |
| `value` | 거래대금 | 당일 거래대금, 전일 대비 변화, 20일 단순평균 대비 배수 |
| `volume` | 거래량 | 당일 거래량, 전일 대비 변화, 20일 단순평균 대비 배수 |
| `new_psych` | 신심리도 | 10일 상승·하락 일수와 상승·하락 폭으로 가중한 부호 있는 지표 |
| `disparity` | 이격도 | 종가 / 20일 단순이평 × 100 |
| `psych` | 투자심리도 | 최근 10일 중 전일 대비 종가 상승일 비율 × 100 |
| `ab_ratio` | AB Ratio | 시가(A)와 전일 종가(B) 기준 상·하방 폭의 26일 합 비율. 해당 방향 가격폭의 최솟값은 0 |
| `ad_line` | AD Line | 일별 자금 흐름 거래량 누계, 20일 단순평균 |
| `adx` | ADX | 14일 Wilder 평활 DX |
| `aroon` | Aroon | 기간 25일, 오늘~25일 전 극값의 최근 경과일로 Aroon Up/Down 산출. 두 값 절대 차이를 방향 없는 강도로 사용 |
| `aroon_osc` | Aroon OSC | 동일한 25일 Aroon Up − Down을 부호가 있는 방향 지표로 사용 |
| `atr` | ATR | 14일 Wilder 평활 True Range를 종가로 나눈 백분율로 평가 |
| `bwi` | BWI | 20일 볼린저 상하단 폭 / 중간선 × 100 |
| `cci` | CCI | 전형가격(고·저·종 평균) 20일, 평균 절대편차, 상수 0.015 |
| `cmf` | Chaikin Money Flow | 20일 자금 흐름 거래량 합 / 거래량 합 |
| `chaikin_osc` | Chaikin OSC | AD Line EMA 3일 − EMA 10일 |
| `cmo` | CMO | 9일 상승폭 합과 하락폭 합의 차 / 두 합의 합 × 100 |
| `dmi` | DMI | 14일 Wilder 평활 방향 이동과 ATR로 +DI·−DI 계산 |
| `elder_ray` | Elder Ray Index | 당일 고가·저가 각각에서 종가 EMA 13일 차감 |
| `macd` | MACD | EMA 12·26일, 신호 EMA 9일 |
| `mass` | Mass Index | 일중 고저폭 EMA 9일 / 고저폭 이중 EMA 9일, 비율의 25일 합 |
| `mfi` | MFI | 14일 양·음의 자금 흐름. 전형가격 × 거래량 사용 |
| `momentum` | Momentum | 당일 종가 − 10일 전 종가 |
| `nco` | NCO | 당일 종가 − 9일 전 종가. Momentum과 차분식은 공유하지만 계획에 적힌 참조일이 달라 각각 등록 |
| `nvi` | NVI | 1,000에서 시작해 거래량 감소일 종가 수익률을 복리 반영. 기준 단순평균 255일 |
| `obv` | OBV | 전일 대비 종가 변화 부호 × 거래량 누계, 기준 단순평균 20일 |
| `pvi` | PVI | 1,000에서 시작해 거래량 증가일 종가 수익률을 복리 반영. 기준 단순평균 255일 |
| `rmi` | RMI | 5일 종가 차분의 상승·하락 폭 EMA 14일 |
| `rsi` | RSI | 종가 상승·하락 폭 14일 Wilder 평활 |
| `rvi` | Relative Volatility Index | 종가 모집단 표준편차 10일, 상승일과 비상승일 변동성을 각각 Wilder 14일 평활 |
| `sonar` | Sonar | 종가 EMA 9일과 9일 전의 동일 EMA 차이, 신호 EMA 9일 |
| `stoch_fast` | Stochastic Fast | 고저 범위 5일 %K, %K의 단순평균 3일 %D |
| `stoch_momentum` | Stochastic Momentum | 10일 고저 범위 중점 대비 종가. 분자와 범위에 EMA 3일을 두 번 적용 |
| `stoch_rsi` | Stochastic RSI | RSI 14일의 14일 고저 범위 내 위치 × 100 |
| `stoch_slow` | Stochastic Slow | 고저 5일 %K의 단순평균 3일이 Slow %K, 추가 단순평균 3일이 Slow %D |
| `trix` | TRIX | 종가 12일 삼중 EMA의 전일 대비 변화율(%), 신호 EMA 9일 |
| `volume_osc` | Volume OSC | 거래량 단순평균 5일과 10일의 차 / 10일 평균 × 100 |
| `vr` | VR | 20일 상승일 거래량 / 하락일 거래량 × 100. 보합일 거래량은 절반씩 포함 |
| `williams_r` | Williams %R | 14일 고저 범위에서 최고가 대비 종가 위치, −100~0 |
| `williams_ad` | Williams Acc/Dist | 상승일은 종가 − True Low, 하락일은 종가 − True High의 누계. 보합일 변화 없음, 기준 단순평균 20일 |

통합한 강세·약세 항목은 12개다. 이격도 과열·침체 → 이격도, 이동평균선 크로스 → 이동평균선, CCI 과매수·과매도 → CCI, CMF 크로스 → CMF, DMI 크로스 → DMI, MACD 크로스 → MACD, RSI 과매수·과매도 → RSI, Stochastic Fast 과매수·과매도와 크로스 → Stochastic Fast, Stochastic Slow 과매수·과매도와 크로스 → Stochastic Slow, TRIX 크로스 → TRIX.

## 조합과 평가

- 지표 48개와 조건 204개(`up` 88개, `down` 88개, 방향 없음 28개). 서로 다른 지표 조건 2개 또는 3개를 AND로 묶는다. 방향이 있는 조건은 하나 이상 있어야 하고 모두 같은 방향이어야 한다. 아래 개수는 빈도 하한 적용 전이다.

| 방향 | 조건 2개 | 조건 3개 |
| --- | ---: | ---: |
| 상승 | 6,233 | 239,802 |
| 하락 | 6,233 | 239,802 |
| 합계 | 12,466 | 479,604 |

- **일봉 손익 근사.** 신호일에 해당 방향 ETF(상승 069500, 하락 114800)를 시가 매수·종가 매도한다. 당일 저가가 시가의 99% 이하이면 손절 손익률 −1%로 계산한다. 거래일 왕복 비용 0.13%를 뺀다(편도 수수료 0.015%, 슬리피지 0.05%). 방향이 겹치거나 신호가 없는 날은 쉰다. 쉬는 날 손익은 0으로 포함한다.
- **1단계 2010-01-01~2021-12-31.** 신호 빈도가 거래일의 20% 이상인 조합을 전체 거래일 하루 평균 손익률로 순위화한다. 날짜별 손익의 행을 무작위로 섞어 같은 탐색을 20회(시드 1부터) 반복한다. 어느 방향이든 실제 1위가 해당 방향 무작위 1위 표본의 95% 지점을 넘지 못하면 사용자에게 보고하고 2단계 전에 멈춘다. 통과하면 방향별 상위 50개를 넘긴다.
- **2단계 2022-01-01~2025-11-25.** 1단계 방향별 후보 50개만 같은 방식으로 계산한다. 신호 빈도 20% 미만은 제외한다. 방향별 하루 평균 손익률 1위를 고르고, 후보가 없거나 최고 손익률이 0 이하이면 해당 방향 규칙을 비운다. 두 방향 모두 비면 탐색을 종료한다.
- **3단계 2025-11-26~2026-12-21.** 두 ETF 모두 09:00~09:14 분봉이 있고 앞 20일 준비 구간을 제외한 232일을 평가한다. 해당 방향을 `simulate_day`로 한 번 재생한다. 국장 실전 위험 설정, 15분 돌파 진입, 투입금 620,000원을 사용한다. 항상 쉬기·상승·하락 및 같은 기간 실전 AI 일지(있는 날짜)를 함께 비교한다. 날짜 단위 부트스트랩 10,000회(시드 1)로 하루 평균의 95% 구간을 보고하고, 누적 손익이 양수일 때 통과한다. 결과를 본 뒤 규칙·조건·평가 기간을 고쳐 재실행하는 일은 허용하지 않는다.

## 조건 전체 목록

아래 표는 `conditions.CONDITIONS`에서 ID 순으로 생성했다. `@1`은 조건 기준일 D-1의 직전 거래일(D-2), 첨자 없는 열은 D-1 값이다. 조건 ID를 오름차순 정렬하고 줄바꿈(`\n`)으로 이어 붙인 UTF-8 바이트열(마지막 줄바꿈 없음)의 SHA-256을 `prereg.json`에 기록했다.

| 조건 ID | 지표 | 방향 | 평가식 |
| --- | --- | --- | --- |
| `ab_ratio_above` | `ab_ratio` | up | `ab_b26 > ab_a26` |
| `ab_ratio_below` | `ab_ratio` | down | `ab_b26 < ab_a26` |
| `ab_ratio_cross_down` | `ab_ratio` | down | `ab_b26 < ab_a26 AND ab_b26@1 >= ab_a26@1` |
| `ab_ratio_cross_up` | `ab_ratio` | up | `ab_b26 > ab_a26 AND ab_b26@1 <= ab_a26@1` |
| `ad_line_above` | `ad_line` | up | `ad_line > ad_line_ma20` |
| `ad_line_below` | `ad_line` | down | `ad_line < ad_line_ma20` |
| `ad_line_falling` | `ad_line` | down | `ad_line < ad_line@1` |
| `ad_line_rising` | `ad_line` | up | `ad_line > ad_line@1` |
| `adx_extreme` | `adx` | 없음 | `adx14 >= 35` |
| `adx_high` | `adx` | 없음 | `adx14 >= 25` |
| `adx_low` | `adx` | 없음 | `adx14 < 20` |
| `adx_rising` | `adx` | 없음 | `adx14 > adx14@1` |
| `aroon_extreme` | `aroon` | 없음 | `aroon_strength25 >= 70` |
| `aroon_high` | `aroon` | 없음 | `aroon_strength25 >= 50` |
| `aroon_low` | `aroon` | 없음 | `aroon_strength25 < 25` |
| `aroon_osc_above` | `aroon_osc` | up | `aroon_osc25 > 0` |
| `aroon_osc_below` | `aroon_osc` | down | `aroon_osc25 < 0` |
| `aroon_osc_cross_down` | `aroon_osc` | down | `aroon_osc25 < 0 AND aroon_osc25@1 >= 0` |
| `aroon_osc_cross_up` | `aroon_osc` | up | `aroon_osc25 > 0 AND aroon_osc25@1 <= 0` |
| `aroon_rising` | `aroon` | 없음 | `aroon_strength25 > aroon_strength25@1` |
| `atr_extreme` | `atr` | 없음 | `atr_pct14 >= 2.5` |
| `atr_high` | `atr` | 없음 | `atr_pct14 >= 1.5` |
| `atr_low` | `atr` | 없음 | `atr_pct14 < 0.75` |
| `atr_rising` | `atr` | 없음 | `atr_pct14 > atr_pct14@1` |
| `bollinger_break_down` | `bollinger` | down | `close < bb_dn20 AND close@1 >= bb_dn20@1` |
| `bollinger_break_up` | `bollinger` | up | `close > bb_up20 AND close@1 <= bb_up20@1` |
| `bollinger_inside_lower` | `bollinger` | down | `close < sma20 AND close >= bb_dn20` |
| `bollinger_inside_upper` | `bollinger` | up | `close > sma20 AND close <= bb_up20` |
| `bwi_extreme` | `bwi` | 없음 | `bwi20 >= 12` |
| `bwi_high` | `bwi` | 없음 | `bwi20 >= 8` |
| `bwi_low` | `bwi` | 없음 | `bwi20 < 4` |
| `bwi_rising` | `bwi` | 없음 | `bwi20 > bwi20@1` |
| `cci_deep` | `cci` | up | `cci20 <= -200` |
| `cci_extreme` | `cci` | down | `cci20 >= 200` |
| `cci_high` | `cci` | down | `cci20 >= 100` |
| `cci_low` | `cci` | up | `cci20 <= -100` |
| `chaikin_osc_above` | `chaikin_osc` | up | `chaikin_osc > 0` |
| `chaikin_osc_below` | `chaikin_osc` | down | `chaikin_osc < 0` |
| `chaikin_osc_cross_down` | `chaikin_osc` | down | `chaikin_osc < 0 AND chaikin_osc@1 >= 0` |
| `chaikin_osc_cross_up` | `chaikin_osc` | up | `chaikin_osc > 0 AND chaikin_osc@1 <= 0` |
| `cmf_above` | `cmf` | up | `cmf20 > 0` |
| `cmf_below` | `cmf` | down | `cmf20 < 0` |
| `cmf_cross_down` | `cmf` | down | `cmf20 < 0 AND cmf20@1 >= 0` |
| `cmf_cross_up` | `cmf` | up | `cmf20 > 0 AND cmf20@1 <= 0` |
| `cmo_deep` | `cmo` | up | `cmo9 <= -70` |
| `cmo_extreme` | `cmo` | down | `cmo9 >= 70` |
| `cmo_high` | `cmo` | down | `cmo9 >= 50` |
| `cmo_low` | `cmo` | up | `cmo9 <= -50` |
| `disparity_deep` | `disparity` | up | `disparity20 <= 90` |
| `disparity_extreme` | `disparity` | down | `disparity20 >= 110` |
| `disparity_high` | `disparity` | down | `disparity20 >= 105` |
| `disparity_low` | `disparity` | up | `disparity20 <= 95` |
| `dmi_above` | `dmi` | up | `pdi14 > mdi14` |
| `dmi_below` | `dmi` | down | `pdi14 < mdi14` |
| `dmi_cross_down` | `dmi` | down | `pdi14 < mdi14 AND pdi14@1 >= mdi14@1` |
| `dmi_cross_up` | `dmi` | up | `pdi14 > mdi14 AND pdi14@1 <= mdi14@1` |
| `elder_ray_bear` | `elder_ray` | down | `elder_bull13 < 0` |
| `elder_ray_bear_recovery` | `elder_ray` | up | `elder_bear13 < 0 AND elder_bear13 > elder_bear13@1` |
| `elder_ray_bull` | `elder_ray` | up | `elder_bear13 > 0` |
| `elder_ray_bull_fading` | `elder_ray` | down | `elder_bull13 > 0 AND elder_bull13 < elder_bull13@1` |
| `envelopes_break_down` | `envelopes` | down | `close < env_dn20 AND close@1 >= env_dn20@1` |
| `envelopes_break_up` | `envelopes` | up | `close > env_up20 AND close@1 <= env_up20@1` |
| `envelopes_inside_lower` | `envelopes` | down | `close < sma20 AND close >= env_dn20` |
| `envelopes_inside_upper` | `envelopes` | up | `close > sma20 AND close <= env_up20` |
| `ichimoku_break_down` | `ichimoku` | down | `close < ichi_dn AND close@1 >= ichi_dn@1` |
| `ichimoku_break_up` | `ichimoku` | up | `close > ichi_up AND close@1 <= ichi_up@1` |
| `ichimoku_inside_lower` | `ichimoku` | down | `close < ichi_mid AND close >= ichi_dn` |
| `ichimoku_inside_upper` | `ichimoku` | up | `close > ichi_mid AND close <= ichi_up` |
| `ma_above` | `ma` | up | `sma5 > sma10 AND sma10 > sma20 AND sma20 > sma60 AND sma60 > sma120` |
| `ma_below` | `ma` | down | `sma5 < sma10 AND sma10 < sma20 AND sma20 < sma60 AND sma60 < sma120` |
| `ma_cross_down` | `ma` | down | `sma20 < sma120 AND sma20@1 >= sma120@1` |
| `ma_cross_up` | `ma` | up | `sma20 > sma120 AND sma20@1 <= sma120@1` |
| `macd_above` | `macd` | up | `macd > macd_sig` |
| `macd_below` | `macd` | down | `macd < macd_sig` |
| `macd_cross_down` | `macd` | down | `macd < macd_sig AND macd@1 >= macd_sig@1` |
| `macd_cross_up` | `macd` | up | `macd > macd_sig AND macd@1 <= macd_sig@1` |
| `mass_extreme` | `mass` | 없음 | `mass >= 27` |
| `mass_high` | `mass` | 없음 | `mass >= 26.5` |
| `mass_low` | `mass` | 없음 | `mass < 25` |
| `mass_rising` | `mass` | 없음 | `mass > mass@1` |
| `mfi_deep` | `mfi` | up | `mfi14 <= 10` |
| `mfi_extreme` | `mfi` | down | `mfi14 >= 90` |
| `mfi_high` | `mfi` | down | `mfi14 >= 80` |
| `mfi_low` | `mfi` | up | `mfi14 <= 20` |
| `momentum_above` | `momentum` | up | `momentum10 > 0` |
| `momentum_below` | `momentum` | down | `momentum10 < 0` |
| `momentum_cross_down` | `momentum` | down | `momentum10 < 0 AND momentum10@1 >= 0` |
| `momentum_cross_up` | `momentum` | up | `momentum10 > 0 AND momentum10@1 <= 0` |
| `nco_above` | `nco` | up | `nco9 > 0` |
| `nco_below` | `nco` | down | `nco9 < 0` |
| `nco_cross_down` | `nco` | down | `nco9 < 0 AND nco9@1 >= 0` |
| `nco_cross_up` | `nco` | up | `nco9 > 0 AND nco9@1 <= 0` |
| `new_psych_deep` | `new_psych` | up | `new_psych10 <= -50` |
| `new_psych_extreme` | `new_psych` | down | `new_psych10 >= 90` |
| `new_psych_high` | `new_psych` | down | `new_psych10 >= 75` |
| `new_psych_low` | `new_psych` | up | `new_psych10 <= -25` |
| `nvi_above` | `nvi` | up | `nvi > nvi_ma255` |
| `nvi_below` | `nvi` | down | `nvi < nvi_ma255` |
| `nvi_falling` | `nvi` | down | `nvi < nvi@1` |
| `nvi_rising` | `nvi` | up | `nvi > nvi@1` |
| `obv_above` | `obv` | up | `obv > obv_ma20` |
| `obv_below` | `obv` | down | `obv < obv_ma20` |
| `obv_falling` | `obv` | down | `obv < obv@1` |
| `obv_rising` | `obv` | up | `obv > obv@1` |
| `pivot_resistance_close` | `pivot` | down | `pivot_res_gap <= 0.5` |
| `pivot_resistance_near` | `pivot` | down | `pivot_res_gap <= 1` |
| `pivot_support_close` | `pivot` | up | `pivot_sup_gap <= 0.5` |
| `pivot_support_near` | `pivot` | up | `pivot_sup_gap <= 1` |
| `price_channel_break_down` | `price_channel` | down | `close < pc_dn20 AND close@1 >= pc_dn20@1` |
| `price_channel_break_up` | `price_channel` | up | `close > pc_up20 AND close@1 <= pc_up20@1` |
| `price_channel_inside_lower` | `price_channel` | down | `close < pc_mid20 AND close >= pc_dn20` |
| `price_channel_inside_upper` | `price_channel` | up | `close > pc_mid20 AND close <= pc_up20` |
| `psych_deep` | `psych` | up | `psych10 <= 20` |
| `psych_extreme` | `psych` | down | `psych10 >= 80` |
| `psych_high` | `psych` | down | `psych10 >= 70` |
| `psych_low` | `psych` | up | `psych10 <= 30` |
| `pvi_above` | `pvi` | up | `pvi > pvi_ma255` |
| `pvi_below` | `pvi` | down | `pvi < pvi_ma255` |
| `pvi_falling` | `pvi` | down | `pvi < pvi@1` |
| `pvi_rising` | `pvi` | up | `pvi > pvi@1` |
| `ribbon_break_down` | `ribbon` | down | `close < ribbon_dn AND close@1 >= ribbon_dn@1` |
| `ribbon_break_up` | `ribbon` | up | `close > ribbon_up AND close@1 <= ribbon_up@1` |
| `ribbon_inside_lower` | `ribbon` | down | `close < ribbon_mid AND close >= ribbon_dn` |
| `ribbon_inside_upper` | `ribbon` | up | `close > ribbon_mid AND close <= ribbon_up` |
| `rmi_deep` | `rmi` | up | `rmi <= 20` |
| `rmi_extreme` | `rmi` | down | `rmi >= 80` |
| `rmi_high` | `rmi` | down | `rmi >= 70` |
| `rmi_low` | `rmi` | up | `rmi <= 30` |
| `rsi_deep` | `rsi` | up | `rsi14 <= 20` |
| `rsi_extreme` | `rsi` | down | `rsi14 >= 80` |
| `rsi_high` | `rsi` | down | `rsi14 >= 70` |
| `rsi_low` | `rsi` | up | `rsi14 <= 30` |
| `rvi_above` | `rvi` | up | `rvi10 > 50` |
| `rvi_below` | `rvi` | down | `rvi10 < 50` |
| `rvi_cross_down` | `rvi` | down | `rvi10 < 50 AND rvi10@1 >= 50` |
| `rvi_cross_up` | `rvi` | up | `rvi10 > 50 AND rvi10@1 <= 50` |
| `sar_above` | `sar` | up | `close > sar` |
| `sar_below` | `sar` | down | `close < sar` |
| `sar_cross_down` | `sar` | down | `close < sar AND close@1 >= sar@1` |
| `sar_cross_up` | `sar` | up | `close > sar AND close@1 <= sar@1` |
| `sonar_above` | `sonar` | up | `sonar > sonar_sig` |
| `sonar_below` | `sonar` | down | `sonar < sonar_sig` |
| `sonar_cross_down` | `sonar` | down | `sonar < sonar_sig AND sonar@1 >= sonar_sig@1` |
| `sonar_cross_up` | `sonar` | up | `sonar > sonar_sig AND sonar@1 <= sonar_sig@1` |
| `stoch_fast_above` | `stoch_fast` | up | `fast_k > fast_d` |
| `stoch_fast_below` | `stoch_fast` | down | `fast_k < fast_d` |
| `stoch_fast_cross_down` | `stoch_fast` | down | `fast_k < fast_d AND fast_k@1 >= fast_d@1` |
| `stoch_fast_cross_up` | `stoch_fast` | up | `fast_k > fast_d AND fast_k@1 <= fast_d@1` |
| `stoch_fast_deep` | `stoch_fast` | up | `fast_k <= 10` |
| `stoch_fast_extreme` | `stoch_fast` | down | `fast_k >= 90` |
| `stoch_fast_high` | `stoch_fast` | down | `fast_k >= 80` |
| `stoch_fast_low` | `stoch_fast` | up | `fast_k <= 20` |
| `stoch_momentum_deep` | `stoch_momentum` | up | `smi <= -60` |
| `stoch_momentum_extreme` | `stoch_momentum` | down | `smi >= 60` |
| `stoch_momentum_high` | `stoch_momentum` | down | `smi >= 40` |
| `stoch_momentum_low` | `stoch_momentum` | up | `smi <= -40` |
| `stoch_rsi_deep` | `stoch_rsi` | up | `stoch_rsi <= 10` |
| `stoch_rsi_extreme` | `stoch_rsi` | down | `stoch_rsi >= 90` |
| `stoch_rsi_high` | `stoch_rsi` | down | `stoch_rsi >= 80` |
| `stoch_rsi_low` | `stoch_rsi` | up | `stoch_rsi <= 20` |
| `stoch_slow_above` | `stoch_slow` | up | `slow_k > slow_d` |
| `stoch_slow_below` | `stoch_slow` | down | `slow_k < slow_d` |
| `stoch_slow_cross_down` | `stoch_slow` | down | `slow_k < slow_d AND slow_k@1 >= slow_d@1` |
| `stoch_slow_cross_up` | `stoch_slow` | up | `slow_k > slow_d AND slow_k@1 <= slow_d@1` |
| `stoch_slow_deep` | `stoch_slow` | up | `slow_k <= 10` |
| `stoch_slow_extreme` | `stoch_slow` | down | `slow_k >= 90` |
| `stoch_slow_high` | `stoch_slow` | down | `slow_k >= 80` |
| `stoch_slow_low` | `stoch_slow` | up | `slow_k <= 20` |
| `trix_above` | `trix` | up | `trix > trix_sig` |
| `trix_below` | `trix` | down | `trix < trix_sig` |
| `trix_cross_down` | `trix` | down | `trix < trix_sig AND trix@1 >= trix_sig@1` |
| `trix_cross_up` | `trix` | up | `trix > trix_sig AND trix@1 <= trix_sig@1` |
| `value_confirm_down` | `value` | down | `value > value@1 AND close < close@1` |
| `value_confirm_up` | `value` | up | `value > value@1 AND close > close@1` |
| `value_falling` | `value` | 없음 | `value < value@1` |
| `value_high` | `value` | 없음 | `value_rel20 >= 1.5` |
| `value_low` | `value` | 없음 | `value_rel20 <= 0.7` |
| `value_rising` | `value` | 없음 | `value > value@1` |
| `volume_confirm_down` | `volume` | down | `volume > volume@1 AND close < close@1` |
| `volume_confirm_up` | `volume` | up | `volume > volume@1 AND close > close@1` |
| `volume_falling` | `volume` | 없음 | `volume < volume@1` |
| `volume_high` | `volume` | 없음 | `volume_rel20 >= 1.5` |
| `volume_low` | `volume` | 없음 | `volume_rel20 <= 0.7` |
| `volume_osc_above` | `volume_osc` | up | `volume_osc > 0` |
| `volume_osc_below` | `volume_osc` | down | `volume_osc < 0` |
| `volume_osc_falling` | `volume_osc` | down | `volume_osc < volume_osc@1` |
| `volume_osc_rising` | `volume_osc` | up | `volume_osc > volume_osc@1` |
| `volume_profile_resistance_close` | `volume_profile` | down | `vp_res_gap <= 0.5` |
| `volume_profile_resistance_near` | `volume_profile` | down | `vp_res_gap <= 1` |
| `volume_profile_support_close` | `volume_profile` | up | `vp_sup_gap <= 0.5` |
| `volume_profile_support_near` | `volume_profile` | up | `vp_sup_gap <= 1` |
| `volume_rising` | `volume` | 없음 | `volume > volume@1` |
| `vr_above` | `vr` | up | `vr20 > 100` |
| `vr_below` | `vr` | down | `vr20 < 100` |
| `vr_falling` | `vr` | down | `vr20 < vr20@1` |
| `vr_rising` | `vr` | up | `vr20 > vr20@1` |
| `williams_ad_above` | `williams_ad` | up | `williams_ad > williams_ad_ma20` |
| `williams_ad_below` | `williams_ad` | down | `williams_ad < williams_ad_ma20` |
| `williams_ad_falling` | `williams_ad` | down | `williams_ad < williams_ad@1` |
| `williams_ad_rising` | `williams_ad` | up | `williams_ad > williams_ad@1` |
| `williams_r_deep` | `williams_r` | up | `williams_r14 <= -90` |
| `williams_r_extreme` | `williams_r` | down | `williams_r14 >= -10` |
| `williams_r_high` | `williams_r` | down | `williams_r14 >= -20` |
| `williams_r_low` | `williams_r` | up | `williams_r14 <= -80` |
