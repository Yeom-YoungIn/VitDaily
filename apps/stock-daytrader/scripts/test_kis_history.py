import datetime as dt
import json
import tempfile
import unittest
import urllib.error
from contextlib import redirect_stdout
from io import BytesIO, StringIO
from pathlib import Path
from unittest.mock import patch

from kis_history import BASE_CODES, KST, Kis, codes_union, dates_to_fetch, day_bars, in_market_hours, main


def at(s):
    return dt.datetime.fromisoformat(s).replace(tzinfo=KST)


class GuardTest(unittest.TestCase):
    def test_weekday_market_hours_blocked(self):
        self.assertTrue(in_market_hours(at("2026-12-04T08:00")))
        self.assertTrue(in_market_hours(at("2026-12-04T15:44")))

    def test_outside_hours_and_weekend_allowed(self):
        self.assertFalse(in_market_hours(at("2026-12-04T07:59")))
        self.assertFalse(in_market_hours(at("2026-12-04T15:45")))
        self.assertFalse(in_market_hours(at("2026-12-05T10:00")))  # 토요일


class DatesTest(unittest.TestCase):
    complete = {code: {"bars": 380} for code in BASE_CODES}
    manifest = {"days": {"2026-12-02": complete, "2026-12-03": complete}, "non_trading": []}

    def test_today_included_only_after_close(self):
        self.assertEqual(dates_to_fetch(self.manifest, at("2026-12-04T15:44")), [])
        self.assertEqual(dates_to_fetch(self.manifest, at("2026-12-04T15:45")), [dt.date(2026, 12, 4)])

    def test_skips_weekend_and_known_non_trading(self):
        m = {"days": {"2026-12-03": self.complete}, "non_trading": ["2026-12-04"]}
        got = dates_to_fetch(m, at("2026-12-10T18:00"))  # 12-05·06은 주말
        self.assertEqual([str(d) for d in got], ["2026-12-07", "2026-12-08", "2026-12-09", "2026-12-10"])


    def test_revisits_missing_days_and_incomplete_codes(self):
        complete = {code: {"bars": 380} for code in BASE_CODES}
        manifest = {"days": {
            "2026-11-30": complete,
            "2026-12-02": {**complete, "122630": {"bars": 70}},
            "2026-12-03": {code: complete[code] for code in BASE_CODES[:-1]},
            "2026-12-04": complete,
        }}
        self.assertEqual(
            dates_to_fetch(manifest, at("2026-12-04T16:00")),
            [dt.date(2026, 12, d) for d in (1, 2, 3)],
        )


class DownloadTest(unittest.TestCase):
    def test_network_and_non_json_http_errors_are_recorded(self):
        failures = [
            TimeoutError("timed out"),
            urllib.error.URLError("offline"),
            urllib.error.HTTPError("https://example.test", 502, "Bad Gateway", None, BytesIO(b"<html>")),
        ]
        for failure in failures:
            with self.subTest(failure=failure), patch("kis_history.time.sleep"), patch(
                "kis_history.urllib.request.urlopen", side_effect=failure
            ):
                errors = []
                self.assertEqual(day_bars(Kis("key", "secret", "token"), "122630", "20261204", errors), [])
                self.assertEqual(len(errors), 1)
                self.assertIn("20261204 122630", errors[0])


    def test_failed_symbol_does_not_stop_other_downloads(self):
        now = at("2026-12-04T16:00")
        row = {"stck_bsop_date": "20261204", "stck_cntg_hour": "090000",
               "stck_oprc": "100", "stck_hgpr": "100", "stck_lwpr": "100",
               "stck_prpr": "100", "cntg_vol": "1"}

        def urlopen(req, **_kwargs):
            if "FID_INPUT_ISCD=069500" in req.full_url:
                raise TimeoutError("timed out")
            return BytesIO(json.dumps({"rt_cd": "0", "output2": [row]}).encode())

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            history = root / "history"
            history.mkdir()
            manifest_path = history / "manifest.json"
            manifest_path.write_text('{"days": {}, "non_trading": ["2026-12-03"]}')
            (root / "settings.json").write_text("{}")
            with (
                patch.multiple("kis_history", DATA=str(root), HISTORY=str(history)),
                patch("kis_history.dt.datetime") as clock,
                patch("kis_history.secrets", return_value=("key", "secret")),
                patch("kis_history.cached_token", return_value="token"),
                patch("kis_history.append_index"),
                patch("kis_history.time.sleep"),
                patch("kis_history.urllib.request.urlopen", side_effect=urlopen),
                redirect_stdout(StringIO()),
            ):
                clock.now.return_value = now
                self.assertEqual(main([]), 0)
            manifest = json.loads(manifest_path.read_text())
            self.assertEqual(set(manifest["days"]["2026-12-04"]), set(BASE_CODES[1:]))
            self.assertTrue((history / "2026-12-04" / "122630.json").is_file())
            self.assertEqual(manifest["non_trading"], ["2026-12-03"])
            self.assertEqual(len(manifest["run_stats"]["errors"]), 1)
            self.assertIn("20261204 069500", manifest["run_stats"]["errors"][0])


class CodesTest(unittest.TestCase):
    def test_union_keeps_base_first_without_duplicates(self):
        s = {"engines": {"paper": {"mapping": {"up": {"code": "122630"}, "down": {"code": "999999"}}}, "live": {"mapping": {"up": {"code": "888888"}}}}}
        self.assertEqual(codes_union(s), ["069500", "122630", "114800", "252670", "999999", "888888"])

    def test_missing_mapping_is_ok(self):
        self.assertEqual(codes_union({"engines": {"paper": {}}}), ["069500", "122630", "114800", "252670"])


if __name__ == "__main__":
    unittest.main()
