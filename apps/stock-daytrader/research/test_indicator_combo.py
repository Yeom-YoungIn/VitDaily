import hashlib
from itertools import combinations
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import numpy as np
import pandas as pd

from conditions import CONDITIONS, Condition, matrix
from daily_fetch import parse_daily
import indicator_combo
from indicator_combo import day_pnl, load_stage, search
from indicators import compute


def kis_row(day, close="105"):
    return {"stck_bsop_date": day, "stck_oprc": "100", "stck_hgpr": "110",
            "stck_lwpr": "95", "stck_clpr": close, "acml_vol": "12", "acml_tr_pbmn": "1250"}


class ParseDailyTest(unittest.TestCase):
    def test_maps_fields_sorts_and_dedupes(self):
        actual = parse_daily([kis_row("20261221"), kis_row("20261218", "103"), kis_row("20261221")])
        self.assertEqual(actual, [
            {"date": "2026-12-18", "open": 100.0, "high": 110.0, "low": 95.0,
             "close": 103.0, "volume": 12, "value": 1250},
            {"date": "2026-12-21", "open": 100.0, "high": 110.0, "low": 95.0,
             "close": 105.0, "volume": 12, "value": 1250},
        ])

    def test_skips_rows_without_date(self):
        actual = parse_daily([{"stck_bsop_date": ""}, {}, kis_row("20261221")])
        self.assertEqual([row["date"] for row in actual], ["2026-12-21"])


def synthetic(days=400):
    rng = np.random.default_rng(0)
    close = 100 * np.exp(rng.normal(0, 0.02, days).cumsum())
    opening = close * (1 + rng.normal(0, 0.005, days))
    volume = rng.integers(100, 1000, days)
    return pd.DataFrame({"open": opening, "high": np.maximum(opening, close) * 1.01,
                         "low": np.minimum(opening, close) * 0.99, "close": close,
                         "volume": volume, "value": (volume * close).astype(int)},
                        index=pd.bdate_range("2020-01-01", periods=days))


class IndicatorConditionTest(unittest.TestCase):
    def test_conditions_ignore_same_day_and_later_rows(self):
        raw = synthetic()
        day = raw.index[299]
        before = matrix(compute(raw)).loc[day]
        changed = raw.copy()
        changed.loc[day:, ["open", "high", "low", "close"]] *= 3
        pd.testing.assert_series_equal(before, matrix(compute(changed)).loc[day])
        pd.testing.assert_series_equal(before, matrix(compute(raw.loc[:day])).loc[day])

    def test_warmup_nan_is_false(self):
        ind = compute(synthetic(60))
        actual = matrix(ind)
        self.assertEqual(len(actual), 60)
        self.assertTrue((actual.dtypes == bool).all())
        self.assertFalse(actual.iloc[0].any())
        for name in ("ma", "ichimoku", "volume_profile"):
            ids = [condition.id for condition in CONDITIONS if condition.indicator == name]
            self.assertTrue(ids)
            self.assertFalse(actual[ids].to_numpy().any())

    def test_rsi_monotonic_rise_is_100(self):
        raw = synthetic(30)
        raw["close"] = np.arange(100, 130, dtype=float)
        raw["open"] = raw["close"] - 0.25
        raw["high"] = raw["close"] + 1
        raw["low"] = raw["close"] - 1
        self.assertEqual(compute(raw)["rsi14"].iloc[-1], 100)

    def test_every_condition_has_known_direction_and_unique_id(self):
        ids = [condition.id for condition in CONDITIONS]
        directions = {condition.direction for condition in CONDITIONS}
        self.assertEqual(len(ids), len(set(ids)))
        self.assertTrue(directions <= {"up", "down", None})
        self.assertTrue({"up", "down"} <= directions)


class ComboSearchTest(unittest.TestCase):
    def test_day_pnl_stop_and_cost(self):
        bars = pd.DataFrame({"open": [100, 100, 100], "low": [98.9, 99.5, 99], "close": [101, 101, 101]})
        np.testing.assert_allclose(day_pnl(bars, 1.0, 0.13), [-1.13, 0.87, -1.13])

    def test_search_matches_brute_force(self):
        rng = np.random.default_rng(52)
        ids = list("abcdef")
        metadata = [Condition(key, key, "up", None) for key in ids]
        cond = pd.DataFrame(rng.random((200, 6)) < 0.5, columns=ids)
        pnl = pd.DataFrame({"up": rng.normal(size=len(cond))})
        expected = {}
        for size in (2, 3):
            for keys in combinations(ids, size):
                signal = cond[list(keys)].all(axis=1)
                expected[keys] = (pnl["up"].where(signal, 0).mean(), signal.mean(), signal.sum())
        with patch.object(indicator_combo, "CONDITIONS", metadata):
            result = search(cond, pnl, "up", max_size=3, min_ratio=0)
        self.assertTrue(result["mean"].is_monotonic_decreasing)
        self.assertEqual(set(result["combo"]), set(expected))
        for row in result.itertuples(index=False):
            np.testing.assert_allclose((row.mean, row.ratio, row.n), expected[row.combo], atol=1e-9, rtol=0)

    def test_search_drops_rare_and_wrong_direction(self):
        metadata = [Condition(key, name, direction, None) for key, name, direction in (
            ("a", "a", "up"), ("b", "b", None), ("c", "c", None), ("d", "d", "down"),
            ("e", "e", "up"), ("f", "a", "up"),
        )]
        cond = pd.DataFrame({"a": True, "b": True, "c": True, "d": True,
                             "e": [True] + [False] * 9, "f": True})
        pnl = pd.DataFrame({"up": 1.0}, index=cond.index)
        with patch.object(indicator_combo, "CONDITIONS", metadata):
            result = search(cond, pnl, "up", max_size=3, min_ratio=0.2)
        self.assertEqual(set(result["combo"]), {("a", "b"), ("a", "c"), ("b", "f"), ("c", "f"),
                                                ("a", "b", "c"), ("b", "c", "f")})


class StageLoadTest(unittest.TestCase):
    def test_stage_slices_cut_future_rows(self):
        raw = synthetic(550)
        raw.index.name = "date"
        prereg = {"stage1": {"start": "2021-06-01", "end": "2021-12-31"}, "stop_pct": 1.0, "cost_pct": 0.13,
                  "conditions_sha256": hashlib.sha256("\n".join(sorted(c.id for c in CONDITIONS)).encode()).hexdigest()}
        with TemporaryDirectory() as directory, patch.object(indicator_combo, "DATA", directory), \
                patch.object(indicator_combo, "compute", wraps=compute) as indicator_compute:
            daily = Path(directory) / "research" / "daily_v"
            daily.mkdir(parents=True)
            for code in ("069500", "114800"):
                rows = raw.reset_index().assign(date=raw.index.strftime("%Y-%m-%d")).to_dict("records")
                (daily / f"{code}.json").write_text(json.dumps(rows))
            cond, pnl = load_stage("stage1", prereg)
            self.assertEqual(len(cond), len(raw.loc["2021-06-01":"2021-12-31"]))
            self.assertEqual(cond.index[-1], pd.Timestamp("2021-12-31"))
            compute_input = indicator_compute.call_args.args[0]
            self.assertEqual(compute_input.index[0], raw.index[0])
            self.assertEqual(compute_input.index[-1], cond.index[-1])

            columns = ["open", "high", "low", "close", "volume", "value"]
            raw.loc["2022-01-01":, columns] = 0
            rows = raw.reset_index().assign(date=raw.index.strftime("%Y-%m-%d")).to_dict("records")
            for code in ("069500", "114800"):
                (daily / f"{code}.json").write_text(json.dumps(rows))
            changed_cond, changed_pnl = load_stage("stage1", prereg)
            pd.testing.assert_frame_equal(changed_cond, cond)
            pd.testing.assert_frame_equal(changed_pnl, pnl)

    def test_stage_rejects_unregistered_conditions_before_loading_data(self):
        with self.assertRaisesRegex(ValueError, "conditions_sha256"):
            load_stage("stage1", {"conditions_sha256": "wrong"})
