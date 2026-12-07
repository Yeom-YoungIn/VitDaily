#!/usr/bin/env python3
"""Search historical stock-daytrader judgments and KOSPI200 daily bars (read only)."""

import argparse
from collections import Counter
from datetime import date as calendar_date, datetime, time, timedelta, timezone
import json
import math
from pathlib import Path
import re
import statistics
import sys

DATA = Path.home() / "Library/Application Support/stock-daytrader"
KST = timezone(timedelta(hours=9))
REGIMES = {"up": "상승", "down": "하락", "sideways": "횡보"}
MODES = {"paper": "[모의]", "live": "[실전]"}
EXITS = {
    "PerTradeStop": "손절", "DailyLossLimit": "일일 한도", "Invalidated": "판단 틀림",
    "ForceClose": "강제 청산", "UserStop": "사용자 중지", "Carryover": "이월 정리",
    "Replan": "갈아타기", "TrailingStop": "익절(트레일링)",
}
INDICATORS = {
    "sox": ("sox_pct", "SOX"),
    "nasdaq": ("nasdaq_pct", "나스닥"),
    "sp500": ("sp500_pct", "S&P 500"),
    "usdkrw_change": ("usdkrw_change_pct", "환율"),
    "kospi200_prev": ("kospi200_prev_pct", "전일 KOSPI200"),
    "night_futures": ("kospi200_night_futures_pct", "야간선물"),
    "foreign_net_buy": ("foreign_net_buy_krw_bn", "외국인"),
    "institution_net_buy": ("institution_net_buy_krw_bn", "기관"),
    "samsung_prev": ("samsung_prev_pct", "삼성전자"),
    "hynix_prev": ("hynix_prev_pct", "SK하이닉스"),
    "foreign_intraday": ("foreign_intraday_krw_bn", "오전 외국인"),
    "institution_intraday": ("institution_intraday_krw_bn", "오전 기관"),
}
FLOW_KEYS = ("prev_intraday", "trend_5d", "streak", "reversals_3d")
TREND_SESSIONS = 5
DEFAULTS = {
    "weights_morning": {
        "sox": 2, "nasdaq": 1, "sp500": 0.5, "usdkrw_change": 1,
        "prev_intraday": 2, "trend_5d": 2, "streak": 1, "reversals_3d": 1,
        "kospi200_prev": 1, "night_futures": 2, "foreign_net_buy": 1.5,
        "institution_net_buy": 1, "samsung_prev": 0.5, "hynix_prev": 0.5,
    },
    "weights_midday_extra": {
        "index_vs_open": 3, "gap": 1.5, "morning_regime": 1,
        "foreign_intraday": 1.5, "institution_intraday": 1,
    },
    "event_bonus": 0.3, "max_distance": 1.5, "top_n": 5,
    "flow_max_distance": 1.0, "flow_top_n": 10,
    # Search-only cutoffs keep past comparisons stable when current trading settings change.
    "morning_deadline": "08:45", "midday_deadline": "12:45",
}


def read_json(path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None


def obj(value):
    return value if isinstance(value, dict) else {}


def items(value):
    return value if isinstance(value, list) else []


def number(value):
    return type(value) in (int, float) and math.isfinite(value)


def iso_day(value):
    if isinstance(value, str):
        try:
            return calendar_date.fromisoformat(value).isoformat() == value
        except ValueError:
            pass
    return False


def timestamp(value):
    if isinstance(value, str):
        try:
            stamp = datetime.fromisoformat(value.replace("Z", "+00:00"))
            if stamp.tzinfo is not None:
                return stamp.astimezone(KST)
        except (ValueError, OverflowError):
            pass
    return None


def pct(start, end):
    if number(start) and start > 0 and number(end) and end > 0:
        return (end - start) / start * 100
    return None


def load_daily(data, journals):
    rows = {}
    for row in items(read_json(Path(data) / "history/kospi200_daily.json")):
        if iso_day(obj(row).get("date")) and pct(row.get("open"), row.get("close")) is not None:
            rows[row["date"]] = row
    for day, records in journals.items():
        if day in rows:
            continue
        for record in records.values():
            opening, closing = record.get("index_open"), record.get("index_close")
            if not is_closed(record) and pct(opening, closing) is not None:
                rows[day] = {"date": day, "open": opening, "close": closing}
                break
    return [rows[day] for day in sorted(rows)]


def previous_session(data, date, journals, last_daily):
    manifest = obj(read_json(data / "history/manifest.json"))
    closed = {day for day in items(manifest.get("non_trading")) if iso_day(day)}
    closed.update(day for day, records in journals.items() if all(map(is_closed, records.values())))
    day = calendar_date.fromisoformat(date) - timedelta(days=1)
    while day.isoformat() != last_daily and (day.weekday() >= 5 or day.isoformat() in closed):
        day -= timedelta(days=1)
    return day.isoformat()


def korean_features(daily, date):
    prior = [row for row in daily if row["date"] < date]
    features = dict.fromkeys((*FLOW_KEYS, "gap"))
    if not prior:
        return features
    last = prior[-1]
    features["prev_intraday"] = pct(last["open"], last["close"])
    if len(prior) > TREND_SESSIONS:
        features["trend_5d"] = pct(prior[-(TREND_SESSIONS + 1)]["close"], last["close"])
    if len(prior) >= 2:
        streak = 0
        for a, b in zip(reversed(prior[:-1]), reversed(prior[1:])):
            step = (b["close"] > a["close"]) - (b["close"] < a["close"])
            if not step or streak * step < 0:
                break
            streak += step
        features["streak"] = streak
    if len(prior) >= 4:
        features["reversals_3d"] = sum(
            (b["open"] - a["close"]) * (b["close"] - b["open"]) < 0
            for a, b in zip(prior[-4:-1], prior[-3:])
        )
    current = next((row for row in daily if row["date"] == date), None)
    if current:
        features["gap"] = pct(last["close"], current["open"])
    return features


def event_tags(texts):
    combined = " ".join(text.upper() for text in texts if isinstance(text, str))
    keywords = {
        "FOMC": ("FOMC",), "고용": ("고용보고서", "비농업"), "CPI": ("CPI", "소비자물가"),
        "만기": ("만기",), "실적": ("실적",), "금통위": ("금통위",),
    }
    return {tag for tag, words in keywords.items() if any(word in combined for word in words)}


def load_config(data):
    custom = obj(read_json(Path(data) / "similar_days.json"))
    config = {}
    for key, default in DEFAULTS.items():
        value = custom.get(key)
        if isinstance(default, dict):
            config[key] = default | {k: v for k, v in obj(value).items()
                                     if k in default and number(v) and v >= 0}
        elif isinstance(default, str):
            valid = (isinstance(value, str) and re.fullmatch(r"(?:[01][0-9]|2[0-3]):[0-5][0-9]", value)
                     and value < "15:30")
            config[key] = value if valid else default
        elif number(value) and value >= 0 and (type(default) is not int or type(value) is int):
            config[key] = value
        else:
            config[key] = default
    return config


def raw_judgments(folder, date, deadline):
    latest = {}
    for path in sorted(folder.glob("*.json")):
        judgment = obj(read_json(path))
        stamp = timestamp(judgment.get("written_at"))
        model = judgment.get("model_id")
        regime = judgment.get("regime")
        if (judgment.get("status") != "ok" or not isinstance(regime, str) or regime not in REGIMES
                or judgment.get("date") != date or not isinstance(model, str)
                or stamp is None or stamp.date().isoformat() != date or stamp.time() > deadline):
            continue
        if model not in latest or stamp > latest[model][0]:
            latest[model] = (stamp, judgment)
    return [judgment for _, judgment in latest.values()]


def median_indicators(judgments):
    rows = [obj(j.get("indicators")) for j in judgments]
    result = {}
    for key, _ in INDICATORS.values():
        values = [row[key] for row in rows if number(row.get(key))]
        result[key] = statistics.median(values) if values else None
    return result


def short(value, limit=160):
    if not isinstance(value, str):
        return ""
    line = " ".join(value.split())
    return line if len(line) <= limit else line[:limit - 1] + "…"


def note_evidence(folder, before, applied):
    latest = {}
    for path in sorted(folder.glob("*.json")):
        note = obj(read_json(path))
        stamp = timestamp(note.get("written_at"))
        model = note.get("model")
        if (stamp is None or stamp.date().isoformat() >= before
                or not isinstance(model, str) or not isinstance(note.get("summary"), str)):
            continue
        if model not in latest or stamp > latest[model][0]:
            latest[model] = (stamp, note)
    causes = {}
    replan_review = None
    for _, note in sorted(latest.values(), key=lambda entry: entry[0]):
        for cause in items(note.get("causes")):
            stage = obj(cause).get("stage")
            explanation = short(obj(cause).get("text"))
            if stage in ("판단", "종목", "전략", "주문") and explanation:
                causes.setdefault(stage, explanation)
        if not items(note.get("causes")) and (summary := short(note.get("summary"))):
            causes.setdefault("요약", summary)
        if applied and replan_review is None:
            review = note.get("judgment_review")
            if isinstance(review, str):
                for sentence in re.split(r"(?<=[.!?])\s+|\n", review):
                    if ("재계획" in sentence or "계획 유지" in sentence) and any(
                        word in sentence for word in ("손해", "이득", "유리", "불리", "득실", "개선", "악화")
                    ):
                        replan_review = short(sentence)
                        break
    return list(causes.items()), replan_review


def decision_label(plan):
    decision = obj(plan.get("decision"))
    trade = obj(decision.get("Trade"))
    if trade.get("regime") in REGIMES:
        code = short(obj(plan.get("instrument")).get("code"), 20)
        return REGIMES[trade["regime"]] + " 거래" + (f" ({code})" if code else "")
    reason = obj(decision.get("Rest")).get("reason")
    if isinstance(reason, dict) and "SidewaysVote" in reason:
        return "횡보 판단으로 쉼"
    if isinstance(reason, dict):
        reason = next(iter(reason), "")
    return f"쉼({short(reason, 40)})" if reason else "쉼"


def midday_label(outcome):
    applied = obj(outcome.get("Applied"))
    if applied:
        trade = obj(obj(applied.get("decision")).get("Trade"))
        regime = REGIMES.get(trade.get("regime"), "쉼")
        code = short(obj(applied.get("instrument")).get("code"), 20)
        return f"정오 재계획 → {regime}" + (f" ({code})" if code else "")
    for kind, label in (("KeptMorning", "오전 유지"), ("Refused", "재계획 거부"), ("Skipped", "재판단 건너뜀")):
        if kind in outcome:
            detail = obj(outcome[kind])
            reason = short(detail.get("reason"), 72)
            regime = REGIMES.get(obj(obj(detail.get("vote")).get("Trade")).get("regime"))
            if regime and not reason.startswith("정오 "):
                reason = f"정오 {regime} · {reason}"
            return f"{label} ({reason})" if reason else label
    return None


def is_closed(record):
    decision = obj(obj(record.get("plan")).get("decision"))
    return obj(decision.get("Rest")).get("reason") == "NotTradingDay"


def load_journals(root, before):
    grouped = {}
    for mode in MODES:
        for path in (root / mode / "journal").glob("*.json"):
            date = path.stem
            if not iso_day(date) or date >= before:
                continue
            record = obj(read_json(path))
            if record.get("date") == date:
                grouped.setdefault(date, {})[mode] = record
    return grouped


def load_days(data, before, *, cfg=None, journals=None):
    root = Path(data)
    if cfg is None:
        cfg = load_config(root)
    if journals is None:
        journals = load_journals(root, before)
    morning_deadline = time.fromisoformat(cfg["morning_deadline"])
    noon_deadline = time.fromisoformat(cfg["midday_deadline"])

    days = []
    for date, by_mode in sorted(journals.items()):
        records = {mode: record for mode, record in by_mode.items() if not is_closed(record)}
        scored = [r for r in records.values() if r.get("actual_regime") in REGIMES]
        if not scored:
            continue
        morning = records.get("paper") or scored[0]
        plan = obj(morning.get("plan"))
        votes = Counter(j["regime"] for j in items(morning.get("judgments"))
                        if obj(j).get("regime") in REGIMES)
        modes = {}
        for mode, record in records.items():
            outcome = obj(record.get("midday_outcome"))
            causes, replan_review = note_evidence(root / "retros" / date / mode, before, "Applied" in outcome)
            modes[mode] = {
                "pnl": record.get("realized_pnl_krw"), "exit": record.get("exit_reason"),
                "fills": len(items(record.get("fills"))), "causes": causes, "replan_review": replan_review,
                "decision": decision_label(obj(record.get("plan"))), "midday": midday_label(outcome),
                "actual": record.get("actual_regime"), "midday_actual": record.get("midday_actual_regime"),
                "index_vs_open": pct(record.get("index_open"), record.get("midday_index")),
            }
        noon = next((m for m in modes.values() if m["index_vs_open"] is not None), next(iter(modes.values())))
        folder = root / "judgments" / date
        raw = raw_judgments(folder, date, morning_deadline)
        raw_noon = raw_judgments(folder / "midday", date, noon_deadline)
        morning_events = event_tags(text for j in raw for text in items(j.get("events_today")))
        noon_events = event_tags(text for j in raw_noon for text in items(j.get("events_today")))
        days.append({
            "date": date, "indicators": median_indicators(raw), "midday_indicators": median_indicators(raw_noon),
            "events": morning_events, "midday_events": noon_events, "votes": votes,
            "decision": decision_label(plan), "actual": scored[0]["actual_regime"],
            "midday_actual": next((r["midday_actual_regime"] for r in records.values()
                                   if r.get("midday_actual_regime") in REGIMES), None),
            "midday": noon["midday"], "index_vs_open": noon["index_vs_open"],
            "morning_regime": obj(obj(plan.get("decision")).get("Trade")).get("regime"),
            "modes": modes,
        })
    return days


def rank(today, candidates, weights, today_events, cand_events, event_bonus, max_distance, top_n):
    active = {k: w for k, w in weights.items() if w > 0 and today.get(k) is not None}
    total = sum(active.values())
    scales = {}
    for key in active:
        samples = [features[key] for features, _ in candidates if features.get(key) is not None]
        scales[key] = (statistics.pstdev(samples) if len(samples) >= 2 else 1) or 1

    ranked = []
    for (features, candidate), events in zip(candidates, cand_events):
        used = {k: w for k, w in active.items() if features.get(k) is not None}
        weight = sum(used.values())
        if weight == 0 or weight < total / 2:
            continue
        squared = sum(w * ((today[k] - features[k]) / scales[k]) ** 2 for k, w in used.items())
        distance = max(0, math.sqrt(squared / weight) - event_bonus * len(today_events & events))
        if distance <= max_distance:
            ranked.append((distance, candidate))
    return sorted(ranked, key=lambda entry: entry[0])[:top_n]


def regime_threshold(data):
    value = obj(obj(read_json(Path(data) / "settings.json")).get("scoring")).get("regime_threshold_pct")
    return value if number(value) and value >= 0 else 0.5


def flow_days(daily, date, midday, cfg, threshold, *, gap=None):
    today = korean_features(daily, date)
    weights = {k: cfg["weights_morning"][k] for k in FLOW_KEYS}
    if midday:
        weights["gap"] = cfg["weights_midday_extra"]["gap"]
        if gap is not None:
            today["gap"] = gap
    candidates = []
    for row in daily[TREND_SESSIONS + 1:]:
        if row["date"] >= date:
            break
        features = korean_features(daily, row["date"])
        change = pct(row["open"], row["close"])
        regime = "up" if change >= threshold else "down" if change <= -threshold else "sideways"
        candidates.append((features, dict(date=row["date"], features=features, change_pct=change, regime=regime)))
    return rank(today, candidates, weights, set(), [set()] * len(candidates),
                0, cfg["flow_max_distance"], cfg["flow_top_n"])


def percent(value):
    return "—" if value is None else f"{value:+.2f}%"


def print_card(distance, day, midday):
    date = day["date"]
    weekday = "월화수목금토일"[calendar_date.fromisoformat(date).weekday()]
    events = " · 이벤트 " + ", ".join(sorted(day["events"])) if day["events"] else ""
    print(f"\n{date} ({weekday}) · 거리 {distance:.2f}{events}")
    indicators = day["indicators"]
    if midday:
        indicators = indicators | {k: v for k, v in day["midday_indicators"].items() if v is not None}
    visible = []
    for key, label in INDICATORS.values():
        value = indicators[key]
        if value is not None:
            unit = "%" if key.endswith("_pct") else "십억원"
            visible.append(f"{label} {value:+.2f}{unit}")
    if visible:
        print("지표  " + " · ".join(visible))
    votes = " · ".join(f"{REGIMES[k]} {n}" for k, n in day["votes"].most_common()) or "유효 판단 없음"
    print(f"판단  {votes} → {day['decision']} · 실제: {REGIMES[day['actual']]}")
    for mode, evidence in day["modes"].items():
        pnl = evidence["pnl"]
        trade = f"{pnl:+,.0f}원" if evidence["fills"] and number(pnl) else "손익 미기록" if evidence["fills"] else "없음"
        exit_reason = EXITS.get(evidence["exit"], short(evidence["exit"], 40))
        if exit_reason and evidence["fills"]:
            trade += f" ({exit_reason})"
        actual = REGIMES.get(evidence["actual"], "미기록")
        print(f"거래  {MODES[mode]} {trade} · 오전 {evidence['decision']} · 시가→종가: {actual}")
        noon_actual = REGIMES.get(evidence["midday_actual"], "미기록")
        index = evidence["index_vs_open"]
        if evidence["midday"] or index is not None or evidence["midday_actual"]:
            detail = f" · 정오 계획 시점 지수의 시가 대비 {percent(index)}" if index is not None else ""
            print(f"정오  {MODES[mode]} {evidence['midday'] or '계획 미기록'}{detail} · 정오→종가: {noon_actual}")
        if evidence["replan_review"]:
            print(f"회고  {MODES[mode]} {evidence['replan_review']}")
        if evidence["causes"]:
            print(f"원인  {MODES[mode]} " + " / ".join(f"{stage}: {cause}" for stage, cause in evidence["causes"]))


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("morning", "midday"))
    parser.add_argument("--date", required=True)
    parser.add_argument("--data", type=Path, default=DATA)
    flags = {
        "sox": "sox", "nasdaq": "nasdaq", "sp500": "sp500", "usdkrw-chg": "usdkrw_change",
        "kospi200-prev": "kospi200_prev", "night-futures": "night_futures", "foreign": "foreign_net_buy",
        "institution": "institution_net_buy", "samsung-prev": "samsung_prev", "hynix-prev": "hynix_prev",
        "index-vs-open": "index_vs_open", "gap": "gap", "foreign-intraday": "foreign_intraday",
        "institution-intraday": "institution_intraday",
    }
    for flag, key in flags.items():
        parser.add_argument("--" + flag, dest=key, type=float)
    parser.add_argument("--morning-regime", choices=REGIMES)
    parser.add_argument("--events", nargs="*", default=[])
    args = parser.parse_args(argv)
    if not iso_day(args.date):
        parser.error("--date must be YYYY-MM-DD")
    supplied = {key: getattr(args, key) for key in flags.values() if getattr(args, key) is not None}
    if not all(map(number, supplied.values())):
        parser.error("indicators must be finite")
    midday = args.mode == "midday"
    cfg = load_config(args.data)
    journals = load_journals(args.data, args.date)
    daily = load_daily(args.data, journals)
    prior = [row["date"] for row in daily if row["date"] < args.date]
    last_daily = prior[-1] if prior else None
    expected = previous_session(args.data, args.date, journals, last_daily)
    missing_daily = last_daily != expected
    today = supplied if missing_daily else korean_features(daily, args.date) | supplied
    weights = cfg["weights_morning"]
    if midday:
        weights = weights | cfg["weights_midday_extra"]
        today["morning_regime"] = 0 if args.morning_regime else None

    candidates = []
    events = []
    for day in load_days(args.data, args.date, cfg=cfg, journals=journals):
        indicators = day["indicators"]
        features = korean_features(daily, day["date"])
        tags = day["events"]
        if midday:
            indicators = indicators | {k: v for k, v in day["midday_indicators"].items() if v is not None}
            features["index_vs_open"] = day["index_vs_open"]
            if day["morning_regime"] in REGIMES and args.morning_regime:
                features["morning_regime"] = int(day["morning_regime"] != args.morning_regime)
            tags = tags | day["midday_events"]
        for key, (source, _) in INDICATORS.items():
            features[key] = indicators[source]
        candidates.append((features, day | {"events": tags}))
        events.append(tags)
    cards = rank(today, candidates, weights, event_tags(args.events), events,
                 cfg["event_bonus"], cfg["max_distance"], cfg["top_n"])
    compared = len(candidates)
    if cards:
        print(f"비슷한 날 {len(cards)}장 / 비교한 날 {compared}일")
    else:
        print(f"비슷한 날 없음 (비교한 날 {compared}일)")
    for distance, day in cards:
        print_card(distance, day, midday)

    basis = f" · 마지막 일봉 {last_daily}" if last_daily else ""
    if missing_daily:
        print(f"\n경고: 일봉 누락 {expected} · 일봉으로 계산하는 한국 특징과 흐름 비교 생략")
        flow = []
        flow_compared = 0
    else:
        flow = flow_days(daily, args.date, midday, cfg, regime_threshold(args.data), gap=args.gap)
        flow_compared = max(0, len(prior) - (TREND_SESSIONS + 1))
    print(f"\n한국 장 흐름 유사일 {len(flow)}일 / 비교한 날 {flow_compared}일{basis}")
    counts = Counter()
    for distance, entry in flow:
        f = entry["features"]
        regime = entry["regime"]
        counts[regime] += 1
        print(f"{entry['date']} · 거리 {distance:.2f} · 전일 장중 {percent(f['prev_intraday'])}"
              f" · 5일 {percent(f['trend_5d'])} · 연속 {f['streak']:+d}"
              f" · 결과 {percent(entry['change_pct'])} {REGIMES[regime]}")
    print(" · ".join(f"{label} {counts[key]}" for key, label in REGIMES.items()))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
