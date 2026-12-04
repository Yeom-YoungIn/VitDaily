import datetime as dt
import json
import tempfile
import unittest
import urllib.error
from contextlib import redirect_stdout
from io import BytesIO, StringIO
from pathlib import Path
from unittest.mock import call, patch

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


    def test_min_bars_can_be_lowered_for_short_sessions(self):
        manifest = {"days": {"2026-12-04": {code: {"bars": 320} for code in BASE_CODES}}}
        self.assertEqual(dates_to_fetch(manifest, at("2026-12-04T16:00"), min_bars=320), [])


class DownloadTest(unittest.TestCase):
    def test_rate_limit_stops_at_configured_retry_count(self):
        kis = Kis("key", "secret", "token", {"kis_rate_limit_retries": 1})
        body = b'{"rt_cd": "1", "msg_cd": "EGW00201"}'
        with patch("kis_history.time.sleep"), patch(
            "kis_history.urllib.request.urlopen", side_effect=lambda *_args, **_kwargs: BytesIO(body)
        ):
            errors = []
            self.assertEqual(day_bars(kis, "122630", "20261204", errors), ([], "160000"))
        self.assertEqual(kis.calls, 2)
        self.assertIn("EGW00201", errors[0])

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
                self.assertEqual(day_bars(Kis("key", "secret", "token", {}), "122630", "20261204", errors), ([], "160000"))
                self.assertEqual(len(errors), 1)
                self.assertIn("20261204 122630", errors[0])


    def test_failed_symbol_does_not_stop_other_downloads(self):
        now = at("2026-12-04T16:00")
        row = {"stck_bsop_date": "20261204", "stck_cntg_hour": "090000",
               "stck_oprc": "100", "stck_hgpr": "100", "stck_lwpr": "100",
               "stck_prpr": "100", "cntg_vol": "1"}

        first_success = True

        def urlopen(req, **_kwargs):
            nonlocal first_success
            if "FID_INPUT_ISCD=069500" in req.full_url:
                raise TimeoutError("timed out")
            if first_success:
                first_success = False
                return BytesIO(b'{"rt_cd": "1", "msg_cd": "EGW00215"}')
            return BytesIO(json.dumps({"rt_cd": "0", "output2": [row]}).encode())

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            history = root / "history"
            history.mkdir()
            manifest_path = history / "manifest.json"
            manifest_path.write_text('{"days": {}, "non_trading": ["2026-12-03"]}')
            (root / "settings.json").write_text(json.dumps({
                "kis_min_interval_ms": 700,
                "kis_rate_limit_retries": 1,
                "kis_rate_limit_backoff_ms": 1200,
            }))
            with (
                patch.multiple("kis_history", DATA=str(root), HISTORY=str(history)),
                patch("kis_history.dt.datetime") as clock,
                patch("kis_history.secrets", return_value=("key", "secret")),
                patch("kis_history.cached_token", return_value="token"),
                patch("kis_history.append_index"),
                patch("kis_history.time.sleep") as sleep,
                patch("kis_history.urllib.request.urlopen", side_effect=urlopen),
                redirect_stdout(StringIO()),
            ):
                clock.now.return_value = now
                self.assertEqual(main([]), 0)
            manifest = json.loads(manifest_path.read_text())
            day_entries = manifest["days"]["2026-12-04"]
            self.assertEqual({code for code, entry in day_entries.items() if entry["bars"]}, set(BASE_CODES[1:]))
            self.assertEqual(day_entries["069500"]["resume_hour"], "160000")
            self.assertTrue((history / "2026-12-04" / "122630.json").is_file())
            self.assertEqual(manifest["non_trading"], ["2026-12-03"])
            self.assertEqual(len(manifest["run_stats"]["errors"]), 1)
            self.assertIn("20261204 069500", manifest["run_stats"]["errors"][0])
            self.assertEqual(sleep.call_args_list, [call(0.7), call(0.7), call(1.2), call(0.7), call(0.7), call(0.7)])


class CodesTest(unittest.TestCase):
    def test_union_keeps_base_first_without_duplicates(self):
        s = {"engines": {"paper": {"mapping": {"up": {"code": "122630"}, "down": {"code": "999999"}}}, "live": {"mapping": {"up": {"code": "888888"}}}}}
        self.assertEqual(codes_union(s), ["069500", "122630", "114800", "252670", "999999", "888888"])

    def test_missing_mapping_is_ok(self):
        self.assertEqual(codes_union({"engines": {"paper": {}}}), ["069500", "122630", "114800", "252670"])


if __name__ == "__main__":
    unittest.main()
