"""날짜순 OHLCV에서 각 행의 종가까지로 일봉 지표를 계산한다."""

import numpy as np
import pandas as pd


def _ratio(numerator, denominator):
    return numerator / denominator.replace(0, np.nan)


def _ema(values, period):
    return values.ewm(span=period, adjust=False, min_periods=period).mean()


def _wilder(values, period):
    seed = values.rolling(period).mean().first_valid_index()
    if seed is None:
        return pd.Series(np.nan, index=values.index)
    seeded = values.loc[seed:].copy()
    seeded.iloc[0] = values.loc[:seed].iloc[-period:].mean()
    return seeded.ewm(alpha=1 / period, adjust=False, ignore_na=True).mean().reindex(values.index)


def _bounded_strength(gain, loss):
    total = gain + loss
    return (100 * _ratio(gain, total)).mask(total == 0, 50)


def _swing_range(high, low, period):
    return high.rolling(period).max(), low.rolling(period).min()


def _parabolic_sar(high, low, close):
    highs, lows, closes = high.to_numpy(), low.to_numpy(), close.to_numpy()
    sar = np.full(len(close), np.nan)
    if len(close) < 2:
        return pd.Series(sar, index=close.index)

    rising = closes[1] >= closes[0]
    sar[1] = min(lows[:2]) if rising else max(highs[:2])
    extreme = max(highs[:2]) if rising else min(lows[:2])
    step = acceleration = 0.02
    for i in range(2, len(sar)):
        candidate = sar[i - 1] + acceleration * (extreme - sar[i - 1])
        if rising:
            candidate = min(candidate, lows[i - 1], lows[i - 2])
            if lows[i] < candidate:
                candidate, extreme, acceleration, rising = max(extreme, highs[i]), lows[i], step, False
            elif highs[i] > extreme:
                extreme, acceleration = highs[i], min(0.2, acceleration + step)
        else:
            candidate = max(candidate, highs[i - 1], highs[i - 2])
            if highs[i] > candidate:
                candidate, extreme, acceleration, rising = min(extreme, lows[i]), highs[i], step, True
            elif lows[i] < extreme:
                extreme, acceleration = lows[i], min(0.2, acceleration + step)
        sar[i] = candidate
    return pd.Series(sar, index=close.index)


def _volume_profile(close, volume):
    period, bins = 60, 10
    prices, weights = close.to_numpy(), volume.to_numpy(dtype=float)
    support, resistance = np.full(len(close), np.nan), np.full(len(close), np.nan)
    for i in range(period - 1, len(close)):
        window = slice(i + 1 - period, i + 1)
        recent = prices[window]
        bottom, top = recent.min(), recent.max()
        if bottom == top:
            continue
        counts, edges = np.histogram(recent, bins=bins, range=(bottom, top), weights=weights[window])
        levels = ((edges[:-1] + edges[1:]) / 2)[counts > 0]
        below = levels[levels < prices[i]]
        above = levels[levels > prices[i]]
        # 현재가 위·아래에서 누적 거래량이 가장 많은 구간을 고른다.
        occupied = counts[counts > 0]
        if below.size:
            support[i] = below[np.argmax(occupied[levels < prices[i]])]
        if above.size:
            resistance[i] = above[np.argmax(occupied[levels > prices[i]])]
    return pd.Series(support, index=close.index), pd.Series(resistance, index=close.index)


def compute(df: pd.DataFrame) -> pd.DataFrame:
    """정렬된 고유 날짜 인덱스와 유효한 OHLCV를 받는다."""
    if not df.index.is_monotonic_increasing or not df.index.is_unique:
        raise ValueError("일봉은 중복 없이 날짜 오름차순이어야 한다")
    opening, high, low, close = df["open"], df["high"], df["low"], df["close"]
    volume, value = df["volume"], df["value"]
    prev_close = close.shift()
    change = close.diff()
    spread = high - low
    typical = (high + low + close) / 3
    out = {"close": close, "volume": volume, "value": value}

    averages = {n: close.rolling(n).mean() for n in (5, 10, 20, 60, 120)}
    out.update({f"sma{n}": avg for n, avg in averages.items()})
    ribbon = pd.concat([close.rolling(n).mean() for n in range(5, 15)], axis=1)
    out["ribbon_up"], out["ribbon_dn"] = ribbon.max(axis=1, skipna=False), ribbon.min(axis=1, skipna=False)
    out["ribbon_mid"] = (out["ribbon_up"] + out["ribbon_dn"]) / 2
    out["vp_sup"], out["vp_res"] = _volume_profile(close, volume)
    out["vp_sup_gap"] = 100 * _ratio(close - out["vp_sup"], out["vp_sup"])
    out["vp_res_gap"] = 100 * _ratio(out["vp_res"] - close, out["vp_res"])

    ma20 = averages[20]
    deviation = close.rolling(20).std(ddof=0)
    out["bb_up20"], out["bb_dn20"] = ma20 + 2 * deviation, ma20 - 2 * deviation
    out["bwi20"] = 100 * _ratio(out["bb_up20"] - out["bb_dn20"], ma20)
    out["env_up20"], out["env_dn20"] = ma20 * 1.06, ma20 * 0.94
    out["pc_up20"], out["pc_dn20"] = (line.shift() for line in _swing_range(high, low, 20))
    out["pc_mid20"] = (out["pc_up20"] + out["pc_dn20"]) / 2
    high9, low9 = _swing_range(high, low, 9)
    high26, low26 = _swing_range(high, low, 26)
    high52, low52 = _swing_range(high, low, 52)
    conversion, base = (high9 + low9) / 2, (high26 + low26) / 2
    span_a, span_b = ((conversion + base) / 2).shift(26), ((high52 + low52) / 2).shift(26)
    out["ichi_up"] = pd.concat([span_a, span_b], axis=1).max(axis=1, skipna=False)
    out["ichi_dn"] = pd.concat([span_a, span_b], axis=1).min(axis=1, skipna=False)
    out["ichi_mid"] = (span_a + span_b) / 2
    out["sar"] = _parabolic_sar(high, low, close)
    pivot = typical.shift()
    support, resistance = 2 * pivot - high.shift(), 2 * pivot - low.shift()
    out["pivot_sup_gap"] = (100 * _ratio(close - support, support)).abs()
    out["pivot_res_gap"] = (100 * _ratio(close - resistance, resistance)).abs()

    for name, values in (("volume", volume), ("value", value)):
        out[f"{name}_rel20"] = _ratio(values, values.rolling(20).mean())
    up = (change > 0).where(change.notna()).rolling(10).sum()
    down = (change < 0).where(change.notna()).rolling(10).sum()
    gain10 = change.clip(lower=0).rolling(10).sum()
    loss10 = (-change).clip(lower=0).rolling(10).sum()
    out["psych10"] = up * 10
    out["new_psych10"] = 10 * _ratio(up * gain10 - down * loss10, gain10 + loss10)
    out["disparity20"] = 100 * _ratio(close, ma20)
    out["ab_a26"] = _ratio((high - opening).rolling(26).sum(), (opening - low).rolling(26).sum())
    out["ab_b26"] = _ratio((high - prev_close).clip(lower=0).rolling(26).sum(),
                          (prev_close - low).clip(lower=0).rolling(26).sum())

    true_high = pd.concat([high, prev_close], axis=1).max(axis=1)
    true_low = pd.concat([low, prev_close], axis=1).min(axis=1)
    true_range = true_high - true_low
    atr = _wilder(true_range, 14)
    out["atr14"] = atr
    out["atr_pct14"] = 100 * _ratio(atr, close)
    up_move, down_move = high.diff(), -low.diff()
    plus_dm = up_move.where((up_move > down_move) & (up_move > 0), 0).where(up_move.notna())
    minus_dm = down_move.where((down_move > up_move) & (down_move > 0), 0).where(down_move.notna())
    pdi = 100 * _ratio(_wilder(plus_dm, 14), atr)
    mdi = 100 * _ratio(_wilder(minus_dm, 14), atr)
    dx = (100 * _ratio((pdi - mdi).abs(), pdi + mdi)).mask((pdi + mdi) == 0, 0)
    out.update({"pdi14": pdi, "mdi14": mdi, "adx14": _wilder(dx, 14)})
    aroon_up = 100 - 4 * high.rolling(26).apply(lambda a: np.argmax(a[::-1]), raw=True)
    aroon_down = 100 - 4 * low.rolling(26).apply(lambda a: np.argmin(a[::-1]), raw=True)
    out.update({"aroon_up25": aroon_up, "aroon_dn25": aroon_down, "aroon_osc25": aroon_up - aroon_down,
                "aroon_strength25": (aroon_up - aroon_down).abs()})

    typical20 = typical.rolling(20).mean()
    mean_dev20 = typical.rolling(20).apply(lambda a: np.abs(a - a.mean()).mean(), raw=True)
    out["cci20"] = _ratio(typical - typical20, 0.015 * mean_dev20)
    multiplier = _ratio(2 * close - high - low, spread).mask(spread == 0, 0)
    flow = multiplier * volume
    out["ad_line"] = flow.cumsum()
    out["cmf20"] = _ratio(flow.rolling(20).sum(), volume.rolling(20).sum())
    out["chaikin_osc"] = _ema(out["ad_line"], 3) - _ema(out["ad_line"], 10)
    gain9 = change.clip(lower=0).rolling(9).sum()
    loss9 = (-change).clip(lower=0).rolling(9).sum()
    out["cmo9"] = 100 * _ratio(gain9 - loss9, gain9 + loss9)
    ema13 = _ema(close, 13)
    out["elder_bull13"], out["elder_bear13"] = high - ema13, low - ema13
    out["macd"] = _ema(close, 12) - _ema(close, 26)
    out["macd_sig"] = _ema(out["macd"], 9)
    ema_range = _ema(spread, 9)
    out["mass"] = _ratio(ema_range, _ema(ema_range, 9)).rolling(25).sum()
    raw_flow = typical * volume
    typical_change = typical.diff()
    pos_flow = raw_flow.where(typical_change > 0, 0).where(typical_change.notna()).rolling(14).sum()
    neg_flow = raw_flow.where(typical_change < 0, 0).where(typical_change.notna()).rolling(14).sum()
    out["mfi14"] = _bounded_strength(pos_flow, neg_flow)
    out["momentum10"], out["nco9"] = close.diff(10), close.diff(9)

    returns = close.pct_change(fill_method=None)
    volume_change = volume.diff()
    out["nvi"] = 1000 * (1 + returns.where(volume_change < 0, 0)).cumprod()
    out["pvi"] = 1000 * (1 + returns.where(volume_change > 0, 0)).cumprod()
    out["obv"] = (np.sign(change).fillna(0) * volume).cumsum()
    momentum5 = close.diff(5)
    out["rmi"] = _bounded_strength(_ema(momentum5.clip(lower=0), 14), _ema((-momentum5).clip(lower=0), 14))
    rsi = _bounded_strength(_wilder(change.clip(lower=0), 14), _wilder((-change).clip(lower=0), 14))
    out["rsi14"] = rsi
    sigma10 = close.rolling(10).std(ddof=0)
    rvi_up = _wilder(sigma10.where(change > 0, 0).where(sigma10.notna()), 14)
    rvi_down = _wilder(sigma10.where(change <= 0, 0).where(sigma10.notna()), 14)
    out["rvi10"] = _bounded_strength(rvi_up, rvi_down)
    ema9 = _ema(close, 9)
    out["sonar"] = ema9.diff(9)
    out["sonar_sig"] = _ema(out["sonar"], 9)

    high5, low5 = _swing_range(high, low, 5)
    out["fast_k"] = 100 * _ratio(close - low5, high5 - low5)
    out["fast_d"] = out["fast_k"].rolling(3).mean()
    out["slow_k"] = out["fast_d"]
    out["slow_d"] = out["slow_k"].rolling(3).mean()
    high10, low10 = _swing_range(high, low, 10)
    centered = close - (high10 + low10) / 2
    out["smi"] = 200 * _ratio(_ema(_ema(centered, 3), 3), _ema(_ema(high10 - low10, 3), 3))
    rsi_high, rsi_low = _swing_range(rsi, rsi, 14)
    out["stoch_rsi"] = 100 * _ratio(rsi - rsi_low, rsi_high - rsi_low)
    out["trix"] = 100 * _ema(_ema(_ema(close, 12), 12), 12).pct_change(fill_method=None)
    out["trix_sig"] = _ema(out["trix"], 9)
    vol10 = volume.rolling(10).mean()
    out["volume_osc"] = 100 * _ratio(volume.rolling(5).mean() - vol10, vol10)
    flat_volume = 0.5 * volume.where(change == 0, 0)
    up_volume = (volume.where(change > 0, 0) + flat_volume).where(change.notna())
    down_volume = (volume.where(change < 0, 0) + flat_volume).where(change.notna())
    out["vr20"] = 100 * _ratio(up_volume.rolling(20).sum(), down_volume.rolling(20).sum())
    high14, low14 = _swing_range(high, low, 14)
    out["williams_r14"] = -100 * _ratio(high14 - close, high14 - low14)
    williams_flow = (close - true_low).where(change > 0, (close - true_high).where(change < 0, 0))
    out["williams_ad"] = williams_flow.cumsum()
    for name, period in (("ad_line", 20), ("obv", 20), ("williams_ad", 20), ("nvi", 255), ("pvi", 255)):
        out[f"{name}_ma{period}"] = out[name].rolling(period).mean()
    return pd.DataFrame(out, index=df.index)
