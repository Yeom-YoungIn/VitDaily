"""조합 탐색에 사용할 단일 지표 조건과 전일 기준 행렬."""

from dataclasses import dataclass
import operator
from typing import Callable, Literal, NamedTuple

import pandas as pd


class Condition(NamedTuple):
    id: str
    indicator: str
    direction: Literal["up", "down", None]
    rule: Callable[[pd.DataFrame], pd.Series]


COMPARISONS = {">": operator.gt, "<": operator.lt, ">=": operator.ge, "<=": operator.le}
Operand = str | int | float


def _operand(ind: pd.DataFrame, term: Operand):
    if isinstance(term, str):
        return ind[term[:-2]].shift(1) if term.endswith("@1") else ind[term]
    return term


@dataclass(frozen=True)
class Rule:
    comparisons: tuple[tuple[str, str, Operand], ...]

    @property
    def description(self) -> str:
        return " AND ".join(f"{left} {op} {right}" for left, op, right in self.comparisons)

    def __call__(self, ind: pd.DataFrame) -> pd.Series:
        result = pd.Series(True, index=ind.index)
        for left, op, right in self.comparisons:
            result &= COMPARISONS[op](_operand(ind, left), _operand(ind, right))
        return result


def _condition(name, suffix, direction, *comparisons):
    return Condition(f"{name}_{suffix}", name, direction, Rule(comparisons))


def _crosses(name, left, right):
    previous = f"{right}@1" if isinstance(right, str) else right
    return [
        _condition(name, "cross_up", "up", (left, ">", right), (f"{left}@1", "<=", previous)),
        _condition(name, "cross_down", "down", (left, "<", right), (f"{left}@1", ">=", previous)),
    ]


def _trend(name, left, right=0):
    return [
        *_crosses(name, left, right),
        _condition(name, "above", "up", (left, ">", right)),
        _condition(name, "below", "down", (left, "<", right)),
    ]


def _oscillator(name, line, low, deep, high, extreme):
    return [
        _condition(name, "low", "up", (line, "<=", low)),
        _condition(name, "deep", "up", (line, "<=", deep)),
        _condition(name, "high", "down", (line, ">=", high)),
        _condition(name, "extreme", "down", (line, ">=", extreme)),
    ]


def _band(name, upper, middle, lower):
    return [
        _condition(name, "break_up", "up", ("close", ">", upper), ("close@1", "<=", f"{upper}@1")),
        _condition(name, "break_down", "down", ("close", "<", lower), ("close@1", ">=", f"{lower}@1")),
        _condition(name, "inside_upper", "up", ("close", ">", middle), ("close", "<=", upper)),
        _condition(name, "inside_lower", "down", ("close", "<", middle), ("close", ">=", lower)),
    ]


def _levels(name, support_gap, resistance_gap):
    return [
        _condition(name, "support_near", "up", (support_gap, "<=", 1)),
        _condition(name, "support_close", "up", (support_gap, "<=", 0.5)),
        _condition(name, "resistance_near", "down", (resistance_gap, "<=", 1)),
        _condition(name, "resistance_close", "down", (resistance_gap, "<=", 0.5)),
    ]


def _strength(name, line, low, high, extreme):
    return [
        _condition(name, "low", None, (line, "<", low)),
        _condition(name, "high", None, (line, ">=", high)),
        _condition(name, "extreme", None, (line, ">=", extreme)),
        _condition(name, "rising", None, (line, ">", f"{line}@1")),
    ]


def _slope_and_level(name, line, center):
    return [
        _condition(name, "rising", "up", (line, ">", f"{line}@1")),
        _condition(name, "falling", "down", (line, "<", f"{line}@1")),
        _condition(name, "above", "up", (line, ">", center)),
        _condition(name, "below", "down", (line, "<", center)),
    ]


def _activity(name):
    ratio = f"{name}_rel20"
    return [
        _condition(name, "confirm_up", "up", (name, ">", f"{name}@1"), ("close", ">", "close@1")),
        _condition(name, "confirm_down", "down", (name, ">", f"{name}@1"), ("close", "<", "close@1")),
        _condition(name, "rising", None, (name, ">", f"{name}@1")),
        _condition(name, "falling", None, (name, "<", f"{name}@1")),
        _condition(name, "high", None, (ratio, ">=", 1.5)),
        _condition(name, "low", None, (ratio, "<=", 0.7)),
    ]


CONDITIONS: list[Condition] = [
    *_band("ribbon", "ribbon_up", "ribbon_mid", "ribbon_dn"),
    *_levels("volume_profile", "vp_sup_gap", "vp_res_gap"),
    *_band("bollinger", "bb_up20", "sma20", "bb_dn20"),
    *_crosses("ma", "sma20", "sma120"),
    _condition("ma", "above", "up", ("sma5", ">", "sma10"), ("sma10", ">", "sma20"),
               ("sma20", ">", "sma60"), ("sma60", ">", "sma120")),
    _condition("ma", "below", "down", ("sma5", "<", "sma10"), ("sma10", "<", "sma20"),
               ("sma20", "<", "sma60"), ("sma60", "<", "sma120")),
    *_band("ichimoku", "ichi_up", "ichi_mid", "ichi_dn"),
    *_levels("pivot", "pivot_sup_gap", "pivot_res_gap"),
    *_band("envelopes", "env_up20", "sma20", "env_dn20"),
    *_trend("sar", "close", "sar"),
    *_band("price_channel", "pc_up20", "pc_mid20", "pc_dn20"),
    *_activity("value"),
    *_activity("volume"),
    *_oscillator("new_psych", "new_psych10", -25, -50, 75, 90),
    *_oscillator("disparity", "disparity20", 95, 90, 105, 110),
    *_oscillator("psych", "psych10", 30, 20, 70, 80),
    *_trend("ab_ratio", "ab_b26", "ab_a26"),
    *_slope_and_level("ad_line", "ad_line", "ad_line_ma20"),
    *_strength("adx", "adx14", 20, 25, 35),
    *_strength("aroon", "aroon_strength25", 25, 50, 70),
    *_trend("aroon_osc", "aroon_osc25"),
    *_strength("atr", "atr_pct14", 0.75, 1.5, 2.5),
    *_strength("bwi", "bwi20", 4, 8, 12),
    *_oscillator("cci", "cci20", -100, -200, 100, 200),
    *_trend("cmf", "cmf20"),
    *_trend("chaikin_osc", "chaikin_osc"),
    *_oscillator("cmo", "cmo9", -50, -70, 50, 70),
    *_trend("dmi", "pdi14", "mdi14"),
    _condition("elder_ray", "bull", "up", ("elder_bear13", ">", 0)),
    _condition("elder_ray", "bear", "down", ("elder_bull13", "<", 0)),
    _condition("elder_ray", "bear_recovery", "up", ("elder_bear13", "<", 0),
               ("elder_bear13", ">", "elder_bear13@1")),
    _condition("elder_ray", "bull_fading", "down", ("elder_bull13", ">", 0),
               ("elder_bull13", "<", "elder_bull13@1")),
    *_trend("macd", "macd", "macd_sig"),
    *_strength("mass", "mass", 25, 26.5, 27),
    *_oscillator("mfi", "mfi14", 20, 10, 80, 90),
    *_trend("momentum", "momentum10"),
    *_trend("nco", "nco9"),
    *_slope_and_level("nvi", "nvi", "nvi_ma255"),
    *_slope_and_level("obv", "obv", "obv_ma20"),
    *_slope_and_level("pvi", "pvi", "pvi_ma255"),
    *_oscillator("rmi", "rmi", 30, 20, 70, 80),
    *_oscillator("rsi", "rsi14", 30, 20, 70, 80),
    *_trend("rvi", "rvi10", 50),
    *_trend("sonar", "sonar", "sonar_sig"),
    *_oscillator("stoch_fast", "fast_k", 20, 10, 80, 90),
    *_trend("stoch_fast", "fast_k", "fast_d"),
    *_oscillator("stoch_momentum", "smi", -40, -60, 40, 60),
    *_oscillator("stoch_rsi", "stoch_rsi", 20, 10, 80, 90),
    *_oscillator("stoch_slow", "slow_k", 20, 10, 80, 90),
    *_trend("stoch_slow", "slow_k", "slow_d"),
    *_trend("trix", "trix", "trix_sig"),
    *_slope_and_level("volume_osc", "volume_osc", 0),
    *_slope_and_level("vr", "vr20", 100),
    *_oscillator("williams_r", "williams_r14", -80, -90, -20, -10),
    *_slope_and_level("williams_ad", "williams_ad", "williams_ad_ma20"),
]


def matrix(ind: pd.DataFrame) -> pd.DataFrame:
    previous = ind.shift(1)
    evaluated = {condition.id: condition.rule(previous).fillna(False).astype(bool) for condition in CONDITIONS}
    return pd.DataFrame(evaluated, index=ind.index)
