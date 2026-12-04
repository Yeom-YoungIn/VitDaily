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
            urllib.error.HTTPError("https://example.test", 400, "Bad Request", None, BytesIO(b"<html>")),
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


    def test_http_429_and_502_are_retried(self):
        for status in (429, 502):
            with self.subTest(status=status), patch("kis_history.time.sleep") as sleep, patch(
                "kis_history.urllib.request.urlopen", side_effect=[
                    urllib.error.HTTPError("https://example.test", status, "temporary", None, BytesIO(b"<html>")),
                    BytesIO(b'{"rt_cd": "0"}'),
                ],
            ):
                kis = Kis("key", "secret", "token", {
                    "kis_rate_limit_retries": 1, "kis_rate_limit_backoff_ms": 250,
                })
                self.assertEqual(kis.get("/test", "test", "").get("rt_cd"), "0")
                self.assertEqual(kis.calls, 2)
                self.assertEqual(sleep.call_args_list, [call(1.0), call(0.25), call(1.0)])

    def test_holiday_is_recognized_after_first_request_failed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = self.run_history(root, [TimeoutError(), self.page(), self.page()], runs=3)
            self.assertIn("2026-12-04", manifest["non_trading"])

    def test_repeated_page_stays_incomplete(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            snapshot = ["130000", "153000"]
            manifest = self.run_history(root, [self.page(*snapshot) for _ in range(4)], runs=2)
            entry = manifest["days"]["2026-12-04"]["069500"]
            self.assertEqual(entry["bars"], 2)
            self.assertFalse(entry.get("settled"))
            self.assertIn("resume_hour", entry)
            self.assertTrue(manifest["run_stats"]["errors"])

    def test_legacy_short_completion_is_rechecked(self):
        manifest = {"days": {"2026-12-04": {"069500": {
            "bars": 2, "settled": True, "last_clean_scan": "legacy",
        }}}}
        dates = dates_to_fetch(manifest, at("2026-12-04T16:00"), ["069500"])
        self.assertEqual(dates, [dt.date(2026, 12, 4)])

    def test_short_session_completes_after_two_successful_full_scans(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = self.run_history(root, [page for _ in range(2) for page in (self.page("100000", "153000"), self.page())], runs=3)
            self.assertTrue(manifest["days"]["2026-12-04"]["069500"]["settled"])
            self.assertEqual(manifest["run_stats"]["calls"], 2)

    def test_resume_keeps_saved_bars_and_starts_at_failed_hour(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = self.run_history(root, [self.page("130000"), TimeoutError()], runs=1)
            cursor = manifest["days"]["2026-12-04"]["069500"]["resume_hour"]
            path = root / "2026-12-04" / "069500.json"
            self.assertEqual([b["time"] for b in json.loads(path.read_text())], ["13:00:00"])

            def resume(req, **_kwargs):
                self.assertIn(f"FID_INPUT_HOUR_1={cursor}", req.full_url)
                return self.page("090000")

            self.run_history(root, resume, runs=1)
            self.assertEqual([b["time"] for b in json.loads(path.read_text())], ["09:00:00", "13:00:00"])

    @staticmethod
    def page(*hours):
        rows = [{"stck_bsop_date": "20261204", "stck_cntg_hour": hour,
                 "stck_oprc": "100", "stck_hgpr": "100", "stck_lwpr": "100",
                 "stck_prpr": "100", "cntg_vol": "1"} for hour in hours]
        return BytesIO(json.dumps({"rt_cd": "0", "output2": rows}).encode())

    def run_history(self, root, responses, runs):
        manifest = root / "manifest.json"
        if not manifest.exists():
            manifest.write_text('{"days": {}, "non_trading": ["2026-12-03"]}')
        (root / "settings.json").write_text("{}")
        now = at("2026-12-04T16:00")
        with (
            patch.multiple("kis_history", DATA=str(root), HISTORY=str(root)),
            patch("kis_history.dt.datetime", wraps=dt.datetime) as clock,
            patch("kis_history.secrets", return_value=("key", "secret")),
            patch("kis_history.cached_token", return_value="token"),
            patch("kis_history.append_index"),
            patch("kis_history.codes_union", return_value=["069500"]),
            patch("kis_history.time.sleep"),
            patch("kis_history.urllib.request.urlopen", side_effect=responses),
            redirect_stdout(StringIO()),
        ):
            clock.now.return_value = now
            for _ in range(runs):
                self.assertEqual(main([]), 0)
        return json.loads(manifest.read_text())


class CodesTest(unittest.TestCase):
    def test_union_keeps_base_first_without_duplicates(self):
        s = {"engines": {"paper": {"mapping": {"up": {"code": "122630"}, "down": {"code": "999999"}}}, "live": {"mapping": {"up": {"code": "888888"}}}}}
        self.assertEqual(codes_union(s), ["069500", "122630", "114800", "252670", "999999", "888888"])

    def test_missing_mapping_is_ok(self):
        self.assertEqual(codes_union({"engines": {"paper": {}}}), ["069500", "122630", "114800", "252670"])


if __name__ == "__main__":
    unittest.main()
