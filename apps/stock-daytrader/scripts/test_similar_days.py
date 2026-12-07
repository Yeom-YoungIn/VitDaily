import contextlib
import io
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from similar_days import decision_label, midday_label, event_tags, flow_days, korean_features, load_config, load_days, main, rank


ROWS = [
    dict(date=f"2026-12-{d:02}", open=o, close=c)
    for d, o, c in [(1, 100, 101), (2, 102, 103), (3, 104, 103), (4, 102, 104),
                    (7, 105, 106), (8, 107, 106), (9, 106, 112)]
]


class SimilarDays(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.data = Path(tmp.name)

    def write(self, rel, obj):
        path = self.data / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(obj), encoding="utf-8")

    def test_sideways_rest_labels_distinguish_vote_and_action(self):
        reason = {"SidewaysVote": {"share": 1, "voters": ["a"]}}
        self.assertEqual(decision_label({"decision": {"Rest": {"reason": reason}}}), "횡보 판단으로 쉼")
        outcome = {"KeptMorning": {"reason": "오전 횡보 판단으로 쉼", "vote": {"Trade": {"regime": "down"}}}}
        self.assertIn("정오 하락", midday_label(outcome))

    def test_korean_features_and_events(self):
        earlier = dict(date="2026-11-30", open=100, close=99)
        f = korean_features([earlier, *ROWS], "2026-12-08")
        self.assertAlmostEqual(f["prev_intraday"], (106 / 105 - 1) * 100)
        self.assertAlmostEqual(f["trend_5d"], (106 / 99 - 1) * 100)
        self.assertAlmostEqual(f["gap"], (107 / 106 - 1) * 100)
        self.assertEqual((f["streak"], f["reversals_3d"]), (2, 2))
        self.assertIsNone(korean_features(ROWS[:5], "2026-12-08")["gap"])
        self.assertIsNone(korean_features(ROWS[:5], "2026-12-08")["trend_5d"])
        self.assertEqual(event_tags(["고용보고서", "fomc 경계", "소비자물가"]), {"고용", "FOMC", "CPI"})

    def seed(self):
        date = "2026-12-08"
        self.write("history/kospi200_daily.json", ROWS[::-1])
        plan = {"decision": {"Trade": {"regime": "down"}}, "instrument": {"code": "114800"}}
        day = dict(date=date, actual_regime="down", plan=plan, index_open=100, midday_index=98,
                   midday_actual_regime="up", fills=[{"code": "114800"}], realized_pnl_krw=73355)
        self.write(f"paper/journal/{date}.json", day)
        self.write(f"live/journal/{date}.json",
                   dict(day, actual_regime=None, midday_actual_regime="sideways", fills=[],
                        midday_outcome={"Applied": {"decision": {"Trade": {"regime": "sideways"}},
                                                    "instrument": {"code": "069500"}}}))
        self.write(f"paper/journal/2026-12-07.json", dict(day, date="2026-12-07", actual_regime=None))
        self.write(f"paper/journal/2026-12-06.json", dict(day, date="2026-12-06",
                   plan={"decision": {"Rest": {"reason": "NotTradingDay"}}}))
        self.write(f"paper/journal/2026-12-10.json", dict(day, date="2026-12-10"))
        self.write(f"retros/{date}/paper/old.json", {"model": "legacy", "written_at": date+"T16:00:00+09:00", "summary": "옛 요약"})
        self.write(f"retros/{date}/live/one.json",
                   {"model": "reviewer", "summary": "회고", "written_at": date+"T16:00:00+09:00",
                    "judgment_review": "오전 유지 대비 정오 재계획이 7,740원 손해였다. " + "긴 후기" * 100,
                    "causes": [{"stage": "판단", "text": "정오 판단 수정"}]})
        root = f"judgments/{date}"
        raw = {"date": date, "status": "ok", "regime": "down", "events_today": ["고용보고서"]}
        for sub, name, model, at, sox in [
            ("", "a", "a", "08:30:00+09:00", 3),
            ("", "b", "b", "08:45:00+09:00", 4),
            ("", "late", "a", "08:45:01+09:00", 90),
            ("", "nozone", "d", "08:15:00", 90),
            ("/midday", "good", "a", "03:45:00+00:00", 2),
            ("/midday", "late", "b", "16:00:00+09:00", 90),
        ]:
            self.write(f"{root}{sub}/{name}.json", dict(raw, model_id=model, written_at=date+"T"+at,
                       indicators={"sox_pct": sox, "kospi200_night_futures_pct": -.8}))
        self.write(f"{root}/null.json", dict(raw, regime=None))
        self.write(f"{root}/closed.json", dict(raw, status="market_closed"))
        self.write(f"{root}/array.json", dict(raw, regime=["down"]))
        self.write(f"{root}/object.json", dict(raw, regime={"name": "down"}))
        (self.data / root / "bad.json").write_text("{")
        return day

    def test_loads_modes_and_filters_raw_by_cutoffs(self):
        day = self.seed()
        self.write("paper/journal/2026-12-09.json", dict(day, date="2026-12-09", actual_regime=None))
        self.write("live/journal/2026-12-09.json", dict(day, date="2026-12-09", actual_regime="up"))
        days = load_days(str(self.data), "2026-12-10")
        self.assertEqual([d["date"] for d in days], ["2026-12-08", "2026-12-09"])
        self.assertEqual([d["actual"] for d in days], ["down", "up"])
        d = days[0]
        self.assertEqual(d["indicators"]["sox_pct"], 3.5)
        self.assertEqual(d["indicators"]["kospi200_night_futures_pct"], -.8)
        self.assertEqual(d["midday_indicators"]["sox_pct"], 2)
        self.assertEqual(d["modes"]["paper"]["causes"], [("요약", "옛 요약")])
        self.assertEqual(set(d["modes"]), {"paper", "live"})

    def test_historical_judgments_ignore_current_deadlines(self):
        self.seed()
        day = "2026-12-08"
        self.write(f"judgments/{day}/a.json", {
            "date": day, "model_id": "a", "status": "ok", "regime": "down",
            "written_at": day + "T08:40:00+09:00", "indicators": {"sox_pct": 3},
        })
        before = "2026-12-10"
        original = load_days(self.data, before)[0]
        self.assertEqual(original["indicators"]["sox_pct"], 3.5)
        self.write("settings.json", {"times": {"judge_deadline": "08:35", "midday_deadline": "12:35"}})
        updated = load_days(self.data, before)[0]
        self.assertEqual(updated["indicators"], original["indicators"])
        self.assertEqual(updated["midday_indicators"], original["midday_indicators"])

    def test_search_deadline_overrides_must_be_valid_hhmm(self):
        self.seed()
        before = "2026-12-10"
        self.write("similar_days.json", {"morning_deadline": "08:35", "midday_deadline": "12:35:00"})
        updated = load_days(self.data, before)[0]
        self.assertEqual(updated["indicators"]["sox_pct"], 3)
        self.assertEqual(updated["midday_indicators"]["sox_pct"], 2)
        self.write("similar_days.json", {"morning_deadline": "08:35", "midday_deadline": "12:35"})
        self.assertIsNone(load_days(self.data, before)[0]["midday_indicators"]["sox_pct"])

    def test_weighted_rank_and_config(self):
        self.write("similar_days.json", {"weights_morning": {"sox": 5}, "top_n": 3})
        c = load_config(str(self.data))
        self.assertEqual((c["weights_morning"]["sox"], c["weights_morning"]["nasdaq"], c["top_n"]), (5, 1, 3))
        today = {"sox": 3, "nasdaq": 0}
        candidates = [({"sox": 3, "nasdaq": 0}, "near"), ({"sox": -3, "nasdaq": 0}, "far"),
                      ({"sox": 2}, "half")]
        got = rank(today, candidates, {"sox": 2, "nasdaq": 1}, {"FOMC"},
                   [set(), set(), {"FOMC"}], .3, 1.5, 5)
        self.assertEqual([x for _, x in got], ["near", "half"])
        self.assertEqual(rank(today, candidates[2:], {"sox": 1, "nasdaq": 3},
                              set(), [set()], .3, 9, 5), [])

    def test_flow_result_open_to_close(self):
        cfg = load_config(str(self.data))
        cfg["flow_max_distance"] = 10
        earlier = dict(date="2026-11-30", open=100, close=99)
        got = flow_days([earlier, *ROWS], "2026-12-09", True, cfg, .5, gap=(107 / 106 - 1) * 100)
        self.assertTrue(got)
        self.assertTrue(all(d["date"] < "2026-12-09" for _, d in got))
        self.assertEqual(got[0][1]["regime"], "down")
        self.assertAlmostEqual(got[0][1]["change_pct"], -100 / 107)
        self.assertEqual(flow_days(ROWS[:3], "2026-12-09", False, cfg, .5), [])

    def test_explicit_gap_applies_without_query_day_bar(self):
        cfg = load_config(str(self.data))
        cfg["flow_max_distance"] = 0.1
        cfg["weights_morning"] = dict.fromkeys(cfg["weights_morning"], 0)
        rows = [dict(date=f"2026-12-{d:02}", open=100, close=100) for d in range(1, 7)]
        rows.append(dict(date="2026-12-07", open=101, close=100))
        self.assertEqual(flow_days(rows, "2026-12-08", True, cfg, .5, gap=-1), [])
        got = flow_days(rows, "2026-12-08", True, cfg, .5, gap=1)
        self.assertEqual([d["date"] for _, d in got], ["2026-12-07"])

    def run_search(self, date):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(main(["morning", "--data", str(self.data), "--date", date]), 0)
        return out.getvalue()

    def test_journal_supplies_missing_completed_daily_bar(self):
        self.write("history/kospi200_daily.json", ROWS[:4])
        date = "2026-12-07"
        record = dict(date=date, index_open=105, index_close=106, actual_regime="up")
        self.write(f"paper/journal/{date}.json", dict(record, index_close=None, actual_regime=None))
        self.write(f"live/journal/{date}.json", record)
        self.write("paper/journal/2026-12-08.json", dict(record, date="2026-12-08"))
        output = self.run_search("2026-12-08")
        self.assertIn("마지막 일봉 2026-12-07", output)
        self.assertNotIn("일봉 누락", output)

    def test_missing_prior_session_warns_and_skips_stale_flow(self):
        self.write("history/kospi200_daily.json", ROWS[:4])
        self.write("paper/journal/2026-12-07.json",
                   dict(date="2026-12-07", index_open=105, index_close=None, actual_regime=None))
        output = self.run_search("2026-12-08")
        self.assertIn("일봉 누락 2026-12-07", output)
        self.assertIn("비슷한 날 없음 (비교한 날 0일)", output)
        self.assertIn("한국 장 흐름 유사일 0일", output)
        self.write("history/manifest.json", {"non_trading": ["2026-12-07"]})
        self.assertNotIn("일봉 누락", self.run_search("2026-12-08"))

    def test_only_latest_valid_note_per_model_contributes(self):
        day = self.seed()["date"]
        base = f"retros/{day}/paper"
        for filename, model, stamp, stage, description in [
            ("a", "reviewer", day + "T16:01:00+09:00", "판단", "이전 평가"),
            ("b", "reviewer", day + "T16:02:00+09:00", "판단", "최신 평가"),
            ("c", "reviewer", "2026-12-10T16:00:00+09:00", "판단", "미래 평가"),
            ("d", "other", None, "전략", "시간 누락"),
            ("e", "other", "invalid", "주문", "깨진 시각"),
        ]:
            self.write(f"{base}/{filename}.json", {
                "model": model, "written_at": stamp, "summary": "회고",
                "causes": [{"stage": stage, "text": description}],
            })
        self.assertEqual(load_days(self.data, "2026-12-10")[0]["modes"]["paper"]["causes"],
                         [("요약", "옛 요약"), ("판단", "최신 평가")])

    def test_cli_evidence_and_dates(self):
        self.seed()
        self.write("similar_days.json", {"max_distance": 10, "flow_max_distance": 10})
        def run(*args):
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                self.assertEqual(main(["midday", "--data", str(self.data), *args]), 0)
            return out.getvalue()
        out = run("--date", "2026-12-10", "--gap", "0.93", "--sox", "2", "--morning-regime", "down")
        for expected in ("비슷한 날 1장", "[모의] +73,355원", "114800", "정오 재계획 → 횡보",
                         "069500", "7,740원 손해", "한국 장 흐름 유사일", "2026-12-09", "정오→종가"):
            self.assertIn(expected, out)
        self.assertLess(len(out), 2000)
        self.assertNotIn("2026-12-08", run("--date", "2026-12-08"))
