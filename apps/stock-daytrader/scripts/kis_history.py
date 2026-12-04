#!/usr/bin/env python3
"""과거 분봉을 이어 받는다(모의 서버, 표준 라이브러리만). 장중에는 호출하지 않는다.

사용: python3 scripts/kis_history.py [--dry-run] [--force]
"""
import argparse, datetime as dt, json, os, subprocess, sys, time, urllib.request

KST = dt.timezone(dt.timedelta(hours=9))
BASE = "https://openapivts.koreainvestment.com:29443"
DATA = os.path.expanduser("~/Library/Application Support/stock-daytrader")
HISTORY = f"{DATA}/history"
BASE_CODES = ["069500", "122630", "114800", "252670"]
MIN_BARS = 375
MARKET_OPEN, MARKET_CLOSE = dt.time(8, 0), dt.time(15, 45)
INDEX_START = dt.date(2025, 11, 17)


def in_market_hours(now):
    """평일 08:00 이상 15:45 미만(KST)이면 장중으로 본다."""
    n = now.astimezone(KST)
    return n.weekday() < 5 and MARKET_OPEN <= n.time() < MARKET_CLOSE


def dates_to_fetch(manifest, now):
    """마지막 날짜 다음 날부터 오늘까지의 평일. 오늘은 15:45 이후에만 넣는다."""
    n = now.astimezone(KST)
    known = set(manifest.get("days", {})) | set(manifest.get("non_trading", []))
    if not known:
        return []
    d = dt.date.fromisoformat(max(known)) + dt.timedelta(days=1)
    end = n.date() if n.time() >= MARKET_CLOSE else n.date() - dt.timedelta(days=1)
    out = []
    while d <= end:
        if d.weekday() < 5 and str(d) not in known:
            out.append(d)
        d += dt.timedelta(days=1)
    return out


def codes_union(settings):
    """기본 4종목과 모든 엔진 mapping 종목의 합집합(기본 종목 먼저). 옛 최상위 mapping도 본다."""
    maps = [e.get("mapping") for e in (settings.get("engines") or {}).values()] + [settings.get("mapping")]
    codes = list(BASE_CODES)
    for m in maps:
        for inst in (m or {}).values():
            if inst.get("code") and inst["code"] not in codes:
                codes.append(inst["code"])
    return codes


def secrets():
    out = subprocess.check_output(["security", "find-generic-password", "-s", "stock-daytrader", "-a", "paper", "-w"], text=True)
    v = json.loads(out)
    return v["app_key"], v["app_secret"]


def cached_token(now):
    t = json.load(open(f"{DATA}/paper/kis_token.json"))
    if dt.datetime.fromisoformat(t["expires_at"]).replace(tzinfo=KST) <= now + dt.timedelta(minutes=5):
        sys.exit("토큰 캐시가 만료됐다. 앱을 실행해 토큰을 갱신한 뒤 다시 실행한다.")
    return t["access_token"]


class Kis:
    def __init__(self, key, sec, token):
        self.key, self.sec, self.token = key, sec, token
        self.calls = 0

    def get(self, path, tr, query):
        for attempt in range(4):
            time.sleep(1.6)
            self.calls += 1
            req = urllib.request.Request(BASE + path + query, headers={
                "content-type": "application/json; charset=utf-8", "authorization": f"Bearer {self.token}",
                "appkey": self.key, "appsecret": self.sec, "tr_id": tr, "custtype": "P"})
            try:
                with urllib.request.urlopen(req, timeout=15) as r:
                    v = json.loads(r.read())
            except urllib.error.HTTPError as e:
                v = json.loads(e.read() or b"{}")
            if v.get("msg_cd") in ("EGW00215", "EGW00201") and attempt < 3:
                time.sleep(2)
                continue
            return v
        return v


def wjson(p, obj):
    tmp = p + ".tmp"
    json.dump(obj, open(tmp, "w"), ensure_ascii=False)
    os.replace(tmp, p)


def day_bars(kis, code, ymd, errors):
    bars, hour = {}, "160000"
    for _ in range(8):
        v = kis.get("/uapi/domestic-stock/v1/quotations/inquire-time-dailychartprice", "FHKST03010230",
                    f"?FID_COND_MRKT_DIV_CODE=J&FID_INPUT_ISCD={code}&FID_INPUT_HOUR_1={hour}&FID_INPUT_DATE_1={ymd}&FID_PW_DATA_INCU_YN=Y&FID_FAKE_TICK_INCU_YN=")
        if v.get("rt_cd") != "0":
            errors.append(f"{ymd} {code} {v.get('msg_cd')} {v.get('msg1')}")
            break
        rows = [r for r in v.get("output2") or [] if r.get("stck_bsop_date") == ymd and r.get("stck_cntg_hour")]
        if not rows:
            break
        for r in rows:
            t = r["stck_cntg_hour"]
            bars[t] = {"time": f"{t[:2]}:{t[2:4]}:{t[4:6]}", "open": float(r["stck_oprc"]), "high": float(r["stck_hgpr"]),
                       "low": float(r["stck_lwpr"]), "close": float(r["stck_prpr"]), "volume": int(r["cntg_vol"])}
        earliest = min(r["stck_cntg_hour"] for r in rows)
        if earliest <= "090000" or earliest >= hour:
            break
        hour = earliest
    return [bars[k] for k in sorted(bars)]


def summarize(bars):
    have = {b["time"][:5] for b in bars}
    miss, run = [], None
    for m in range(9 * 60, 15 * 60 + 20):
        hm = f"{m // 60:02d}:{m % 60:02d}"
        if hm not in have:
            run = [run[0], hm] if run else [hm, hm]
        elif run:
            miss.append(run if run[0] != run[1] else run[0])
            run = None
    if run:
        miss.append(run if run[0] != run[1] else run[0])
    return {"bars": len(bars), "first": bars[0]["time"] if bars else None, "last": bars[-1]["time"] if bars else None, "missing": miss}


def append_index(kis, start, end, errors):
    """지수 일봉을 start~end 구간만 받아 기존 파일에 덧붙인다."""
    path = f"{HISTORY}/kospi200_daily.json"
    rows = {r["date"]: r for r in json.load(open(path))} if os.path.exists(path) else {}
    cur = end
    while cur >= start:
        v = kis.get("/uapi/domestic-stock/v1/quotations/inquire-daily-indexchartprice", "FHKUP03500100",
                    f"?FID_COND_MRKT_DIV_CODE=U&FID_INPUT_ISCD=2001&FID_INPUT_DATE_1={start:%Y%m%d}&FID_INPUT_DATE_2={cur:%Y%m%d}&FID_PERIOD_DIV_CODE=D")
        if v.get("rt_cd") != "0":
            errors.append(f"index {cur} {v.get('msg_cd')} {v.get('msg1')}")
            break
        got = [r for r in v.get("output2") or [] if r.get("stck_bsop_date") and f"{start:%Y%m%d}" <= r["stck_bsop_date"] <= f"{cur:%Y%m%d}"]
        if not got:
            break
        for r in got:
            d = r["stck_bsop_date"]
            iso = f"{d[:4]}-{d[4:6]}-{d[6:]}"
            rows[iso] = {"date": iso, "open": float(r["bstp_nmix_oprc"]), "close": float(r["bstp_nmix_prpr"])}
        cur = dt.datetime.strptime(min(r["stck_bsop_date"] for r in got), "%Y%m%d").date() - dt.timedelta(days=1)
    wjson(path, [rows[k] for k in sorted(rows)])
    print("index daily rows", len(rows), flush=True)


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("--dry-run", action="store_true", help="받을 날짜와 종목만 출력한다")
    ap.add_argument("--force", action="store_true", help="장중 가드를 넘긴다")
    args = ap.parse_args(argv)
    now = dt.datetime.now(KST)
    if in_market_hours(now) and not args.force and not args.dry_run:
        print("장중(평일 08:00-15:45)에는 KIS를 호출하지 않는다. --force로만 넘길 수 있다.", file=sys.stderr)
        return 2
    mpath = f"{HISTORY}/manifest.json"
    manifest = json.load(open(mpath)) if os.path.exists(mpath) else {"days": {}, "non_trading": []}
    codes = codes_union(json.load(open(f"{DATA}/settings.json")))
    dates = dates_to_fetch(manifest, now)
    if args.dry_run:
        print("dates", [str(d) for d in dates])
        print("codes", codes)
        return 0
    if not dates:
        print("받을 날짜가 없다")
        return 0
    key, sec = secrets()
    kis = Kis(key, sec, cached_token(now))
    errors = []
    ipath = f"{HISTORY}/kospi200_daily.json"
    last_index = max((r["date"] for r in json.load(open(ipath))), default=None) if os.path.exists(ipath) else None
    try:
        append_index(kis, dt.date.fromisoformat(last_index) + dt.timedelta(days=1) if last_index else INDEX_START, dates[-1], errors)
    except Exception as e:
        errors.append(f"index {e!r}")
    for d in dates:
        ymd, ddir = d.strftime("%Y%m%d"), f"{HISTORY}/{d}"
        for code in codes:
            p = f"{ddir}/{code}.json"
            if os.path.exists(p) and len(json.load(open(p))) >= MIN_BARS:
                manifest["days"].setdefault(str(d), {}).setdefault(code, summarize(json.load(open(p))))
                continue
            bars = day_bars(kis, code, ymd, errors)
            if not bars:
                if code == "069500" and not any(e.startswith(ymd) for e in errors):
                    manifest["non_trading"].append(str(d))
                    break
                continue
            os.makedirs(ddir, exist_ok=True)
            wjson(p, bars)
            manifest["days"].setdefault(str(d), {})[code] = summarize(bars)
        wjson(mpath, manifest)
        print(d, {c: s["bars"] for c, s in manifest["days"].get(str(d), {}).items()}, "calls", kis.calls, flush=True)
    manifest["run_stats"] = {"calls": kis.calls, "errors": errors}
    wjson(mpath, manifest)
    print(json.dumps(manifest["run_stats"], ensure_ascii=False)[:3000])
    return 0


if __name__ == "__main__":
    sys.exit(main())
