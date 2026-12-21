import unittest

import pandas as pd

from early_exit import early_pnl, trade_pnl

BARS = pd.DataFrame({"time": ["09:30:00", "09:31:00", "09:32:00", "09:33:00"], "open": [100.0, 99.0, 98.0, 97.0]})
ROW = {"fee_rate": 0.0, "pnl": -30.0, "fills": [
    {"time": "09:30:00", "price": 100.0, "qty": 10}, {"time": "09:33:00", "price": 97.0, "qty": 10}]}


class EarlyPnlTest(unittest.TestCase):
    def test_signal_before_baseline_exit_sells_at_next_open(self):
        self.assertEqual(early_pnl(ROW, BARS, ["09:31:00"], 0.0), trade_pnl(10, 100.0, 98.0, 0.0))

    def test_signal_too_late_or_before_entry_keeps_baseline(self):
        self.assertEqual(early_pnl(ROW, BARS, ["09:20:00", "09:32:00"], 0.0), -30.0)


if __name__ == "__main__":
    unittest.main()
