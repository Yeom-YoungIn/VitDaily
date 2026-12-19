import datetime as dt
import unittest
from zoneinfo import ZoneInfo

from us_dip import DEFAULTS, completed, merge, notify, replay

CFG = {**DEFAULTS, "start": "2026-12-21"}


def bar(day, open_, close, high=110.0, low=100.0):
    return {"date": f"2026-12-{day}", "open": open_, "high": high, "low": low, "close": close}


# QQQ 고저 100~110: 종가 101은 하위 10%, 105는 중간, 109는 상위 10%
def qqq(*closes):
    return [bar(21 + i, 105.0, c) for i, c in enumerate(closes)]


class ReplayTest(unittest.TestCase):
    def test_buys_a_third_at_next_open_and_sells_all_at_open_after_high_close(self):
        tqqq = [bar(21, 40.0, 41.0), bar(22, 50.0, 49.0), bar(23, 52.0, 53.0), bar(24, 55.0, 60.0)]
        r = replay(qqq(101.0, 101.0, 109.0, 105.0), tqqq, CFG)
        self.assertEqual([d["signal"] for d in r["days"]], ["buy", None, "sell", None])  # 보유 중 저가 마감은 더 사지 않는다
        qty = 1000 / 3 / (50 * 1.001)
        self.assertEqual(len(r["trades"]), 1)
        t = r["trades"][0]
        self.assertEqual((t["buy_date"], t["buy_price"], t["sell_date"], t["sell_price"]), ("2026-12-22", 50.0, "2026-12-24", 55.0))
        self.assertAlmostEqual(t["pnl"], qty * (55 * 0.999 - 50 * 1.001))
        self.assertAlmostEqual(r["days"][1]["equity"], 1000 * 2 / 3 + qty * 49)
        self.assertAlmostEqual(r["days"][-1]["equity"], 1000 + t["pnl"])

    def test_bars_before_start_never_trade(self):
        tqqq = [bar(21 + i, 50.0, 50.0) for i in range(3)]
        r = replay(qqq(101.0, 105.0, 105.0), tqqq, {**CFG, "start": "2026-12-22"})
        self.assertEqual([d["date"] for d in r["days"]], ["2026-12-22", "2026-12-23"])
        self.assertEqual([d["shares"] for d in r["days"]], [0, 0])


class CompletedTest(unittest.TestCase):
    def test_todays_bar_is_used_only_after_the_close(self):
        rows, ny = qqq(105.0, 101.0), ZoneInfo("America/New_York")
        at = lambda h: dt.datetime(2026, 12, 22, h, 30, tzinfo=ny)
        self.assertEqual([r["date"] for r in completed(rows, at(15))], ["2026-12-21"])
        self.assertEqual(len(completed(rows, at(17))), 2)


class MergeTest(unittest.TestCase):
    def test_split_rescales_bars_older_than_the_response(self):
        old = [bar(21, 100.0, 100.0, 110.0, 90.0), bar(22, 100.0, 104.0, 110.0, 90.0)]
        new = [bar(22, 50.0, 52.0, 55.0, 45.0), bar(23, 52.0, 53.0, 55.0, 45.0)]  # 2:1 분할 뒤 수정주가
        self.assertEqual(merge(old, new), [bar(21, 50.0, 50.0, 55.0, 45.0)] + new)
        self.assertEqual(merge([], new), new)


class NotifyTest(unittest.TestCase):
    DAYS = [{"date": f"2026-12-{d}", "signal": s, "ibs": 0.1, "shares": 0, "equity": 1000.0, "close": 50.0, "entry": None}
            for d, s in ((21, "buy"), (22, None), (23, "buy"))]

    def test_sends_each_new_signal_once(self):
        sent = []
        state = notify(self.DAYS, {"notified": "2026-12-21"}, sent.append)
        self.assertEqual(len(sent), 1)
        self.assertIn("2026-12-23", sent[0])
        self.assertEqual(notify(self.DAYS, state, sent.append), state)
        self.assertEqual(len(sent), 1)

    def test_old_signal_is_told_as_already_filled(self):
        sent = []
        notify(self.DAYS, {}, sent.append)
        self.assertIn("기록했습니다", sent[0])
        self.assertIn("매수합니다", sent[1])

    def test_failed_send_is_retried_next_run(self):
        def fail(_):
            raise OSError("down")
        self.assertEqual(notify(self.DAYS, {"notified": "2026-12-21"}, fail), {"notified": "2026-12-22"})


if __name__ == "__main__":
    unittest.main()
