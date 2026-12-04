import datetime as dt
import unittest

from kis_history import KST, codes_union, dates_to_fetch, in_market_hours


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
    manifest = {"days": {"2026-12-02": {}, "2026-12-03": {}}, "non_trading": []}

    def test_today_included_only_after_close(self):
        self.assertEqual(dates_to_fetch(self.manifest, at("2026-12-04T15:44")), [])
        self.assertEqual(dates_to_fetch(self.manifest, at("2026-12-04T15:45")), [dt.date(2026, 12, 4)])

    def test_skips_weekend_and_known_non_trading(self):
        m = {"days": {"2026-12-03": {}}, "non_trading": ["2026-12-04"]}
        got = dates_to_fetch(m, at("2026-12-10T18:00"))  # 12-05·06은 주말
        self.assertEqual([str(d) for d in got], ["2026-12-07", "2026-12-08", "2026-12-09", "2026-12-10"])


class CodesTest(unittest.TestCase):
    def test_union_keeps_base_first_without_duplicates(self):
        s = {"engines": {"paper": {"mapping": {"up": {"code": "122630"}, "down": {"code": "999999"}}}, "live": {"mapping": {"up": {"code": "888888"}}}}}
        self.assertEqual(codes_union(s), ["069500", "122630", "114800", "252670", "999999", "888888"])

    def test_missing_mapping_is_ok(self):
        self.assertEqual(codes_union({"engines": {"paper": {}}}), ["069500", "122630", "114800", "252670"])


if __name__ == "__main__":
    unittest.main()
