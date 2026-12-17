import unittest

import numpy as np
import pandas as pd

from shadow_sideways import features, parse


def synthetic(days=400, seed=0):
    rng = np.random.default_rng(seed)
    idx = pd.bdate_range("2020-01-01", periods=days)
    close = 100 * np.exp(np.cumsum(rng.normal(0, 0.01, days)))
    open_ = close * (1 + rng.normal(0, 0.005, days))
    frame = lambda: pd.DataFrame({"open": open_, "high": np.maximum(open_, close) * 1.01,
                                  "low": np.minimum(open_, close) * 0.99, "close": close}, index=idx)
    return {n: frame() for n in ["kospi200", "vkospi", "spx", "sox", "usdkrw"]}


class FeaturesTest(unittest.TestCase):
    def test_prediction_day_ignores_its_own_and_later_rows(self):
        raw = synthetic()
        day = raw["kospi200"].index[300]
        before = features(raw, [day])
        changed = {n: f.copy() for n, f in raw.items()}
        for f in changed.values():
            f.loc[f.index >= day, ["open", "high", "low", "close"]] *= 3
        pd.testing.assert_frame_equal(before, features(changed, [day]))
        k = raw["kospi200"].iloc[299]
        self.assertAlmostEqual(before["rng1"].iloc[0], (k.high - k.low) / k.open * 100)

    def test_day_without_history_has_missing_inputs(self):
        raw = synthetic()
        self.assertTrue(features(raw, [raw["kospi200"].index[2]])[["rng20", "har_m"]].isna().all(axis=None))


class ParseTest(unittest.TestCase):
    def test_row_missing_any_price_is_skipped(self):
        self.assertIsNone(parse({"stck_bsop_date": "20261216", "ovrs_nmix_prpr": "1", "ovrs_nmix_oprc": ""}))
        self.assertEqual(parse({"stck_bsop_date": "20261216", "ovrs_nmix_oprc": "1", "ovrs_nmix_hgpr": "2",
                                "ovrs_nmix_lwpr": "0.5", "ovrs_nmix_prpr": "1.5", "ovrs_nmix_prdy_clpr": "9"})["close"], 1.5)


if __name__ == "__main__":
    unittest.main()
