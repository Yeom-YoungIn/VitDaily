#!/usr/bin/env python3
"""과거 분봉을 이어 받는다(모의 서버, 표준 라이브러리만). 장중에는 호출하지 않는다.

사용: python3 scripts/kis_history.py [--dry-run] [--force] [--min-bars N]
"""
import argparse, datetime as dt, hashlib, http.client, json, os, subprocess, sys, time, urllib.request

KST = dt.timezone(dt.timedelta(hours=9))
BASE = "https://openapivts.koreainvestment.com:29443"
DATA = os.path.expanduser("~/Library/Application Support/stock-daytrader")
HISTORY = f"{DATA}/history"
BASE_CODES = ["069500", "122630", "114800", "252670"]
MIN_BARS = 375
LAST_BAR_HOUR = "160000"
MARKET_OPEN, MARKET_CLOSE = dt.time(8, 0), dt.time(15, 45)
INDEX_START = dt.date(2025, 11, 17)


def in_market_hours(now):
    """평일 08:00 이상 15:45 미만(KST)이면 장중으로 본다."""
    n = now.astimezone(KST)
    return n.weekday() < 5 and MARKET_OPEN <= n.time() < MARKET_CLOSE


def needs_bars(entry, min_bars):
    return entry.get("resume_hour") is not None or (
        not (entry.get("settled") and entry.get("verified_scan")) and entry.get("bars", 0) < min_bars
    )


def dates_to_fetch(manifest, now, codes=BASE_CODES, min_bars=MIN_BARS):
    """수집 시작일 이후 분봉이 빠진 평일. 오늘은 15:45 이후에만 넣는다."""
    n = now.astimezone(KST)
    days = manifest.get("days", {})
    non_trading = set(manifest.get("non_trading", []))
    known = set(days) | non_trading
    if not known:
        return []
    d = dt.date.fromisoformat(min(known))
    end = n.date() if n.time() >= MARKET_CLOSE else n.date() - dt.timedelta(days=1)
    out = []
    while d <= end:
        day = str(d)
        if d.weekday() < 5 and day not in non_trading:
            saved = days.get(day, {})
            if any(needs_bars(saved.get(code, {}), min_bars) for code in codes):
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


def keychain():
    # 앱이 키를 묶음 항목(계정 all)에 JSON으로 저장한다(kis.rs Keychain).
    return json.loads(subprocess.check_output(["security", "find-generic-password", "-s", "stock-daytrader", "-a", "all", "-w"], text=True))


def secrets():
    paper = keychain().get("paper")
    if not paper:
        sys.exit("키체인에 모의 키가 없다. 앱 설정에서 모의 키를 저장한 뒤 다시 실행한다.")
    v = json.loads(paper)
    return v["app_key"], v["app_secret"]


def paper_token(now, key, sec):
    """앱과 같은 캐시(paper/kis_token.json)를 쓰고, 10분 안에 만료되면 새로 발급해 앱 형식으로 저장한다(kis.rs token)."""
    path = f"{DATA}/paper/kis_token.json"
    try:
        with open(path) as file:
            t = json.load(file)
        if t.get("mode") == "Paper" and dt.datetime.fromisoformat(t["expires_at"]).replace(tzinfo=KST) > now + dt.timedelta(minutes=10):
            return t["access_token"]
    except (OSError, ValueError, KeyError, TypeError):
        pass
    req = urllib.request.Request(BASE + "/oauth2/tokenP", method="POST", headers={"content-type": "application/json; charset=utf-8"},
                                 data=json.dumps({"grant_type": "client_credentials", "appkey": key, "appsecret": sec}).encode())
    try:
        with urllib.request.urlopen(req, timeout=15) as r:
            v = json.loads(r.read())
    except urllib.error.HTTPError as e:
        with e:
            v = {"error_code": f"HTTP {e.code}", "error_description": e.reason}
    if not v.get("access_token") or not v.get("access_token_token_expired"):
        sys.exit(f"토큰 발급 실패: {v.get('error_code')} {v.get('error_description')}")
    expires_at = dt.datetime.strptime(v["access_token_token_expired"], "%Y-%m-%d %H:%M:%S").isoformat()
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + ".tmp"
    with open(os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as file:
        json.dump({"mode": "Paper", "access_token": v["access_token"], "expires_at": expires_at}, file)
    os.replace(tmp, path)
    return v["access_token"]


class Kis:
    def __init__(self, key, sec, token, settings):
        self.key, self.sec, self.token = key, sec, token
        interval_ms = settings.get("kis_min_interval_ms", 1000)
        retries = settings.get("kis_rate_limit_retries", 3)
        backoff_ms = settings.get("kis_rate_limit_backoff_ms", 1500)
        if any(type(value) is not int or value < 0 for value in (interval_ms, retries, backoff_ms)):
            raise ValueError("KIS 호출 간격, 재시도 횟수, 대기 시간은 0 이상의 정수여야 한다")
        self.interval = interval_ms / 1000
        self.retries = retries
        self.backoff = backoff_ms / 1000
        self.calls = 0

    def get(self, path, tr, query):
        for attempt in range(self.retries + 1):
            time.sleep(self.interval)
            self.calls += 1
            req = urllib.request.Request(BASE + path + query, headers={
                "content-type": "application/json; charset=utf-8", "authorization": f"Bearer {self.token}",
                "appkey": self.key, "appsecret": self.sec, "tr_id": tr, "custtype": "P"})
            status = None
            try:
                with urllib.request.urlopen(req, timeout=15) as r:
                    v = json.loads(r.read())
            except urllib.error.HTTPError as e:
                status = e.code
                with e:
                    body = e.read()
                try:
                    v = json.loads(body)
                except (json.JSONDecodeError, UnicodeDecodeError):
                    v = None
                if not isinstance(v, dict) or v.get("rt_cd") == "0":
                    v = {"msg_cd": f"HTTP {e.code}", "msg1": e.reason}
            retryable = status in (429, 502) or v.get("msg_cd") in ("EGW00215", "EGW00201")
            if retryable and attempt < self.retries:
                time.sleep(self.backoff)
                continue
            return v
        return v


def wjson(p, obj):
    tmp = p + ".tmp"
    with open(tmp, "w") as file:
        json.dump(obj, file, ensure_ascii=False)
    os.replace(tmp, p)


def day_bars(kis, code, ymd, errors, hour=LAST_BAR_HOUR):
    bars = {}
    for _ in range(8):
        try:
            v = kis.get("/uapi/domestic-stock/v1/quotations/inquire-time-dailychartprice", "FHKST03010230",
                        f"?FID_COND_MRKT_DIV_CODE=J&FID_INPUT_ISCD={code}&FID_INPUT_HOUR_1={hour}&FID_INPUT_DATE_1={ymd}&FID_PW_DATA_INCU_YN=Y&FID_FAKE_TICK_INCU_YN=")
        except (OSError, http.client.HTTPException, json.JSONDecodeError, UnicodeDecodeError) as e:
            errors.append(f"{ymd} {code} {e}")
            break
        if v.get("rt_cd") != "0":
            errors.append(f"{ymd} {code} {v.get('msg_cd')} {v.get('msg1')}")
            break
        rows = [r for r in v.get("output2") or [] if r.get("stck_bsop_date") == ymd and r.get("stck_cntg_hour")]
        if not rows:
            hour = None
            break
        if any(r["stck_cntg_hour"] > hour for r in rows):
            errors.append(f"{ymd} {code} 분봉 응답이 요청 시각 {hour}보다 늦습니다")
            break
        for r in rows:
            t = r["stck_cntg_hour"]
            bars[t] = {"time": f"{t[:2]}:{t[2:4]}:{t[4:6]}", "open": float(r["stck_oprc"]), "high": float(r["stck_hgpr"]),
                       "low": float(r["stck_lwpr"]), "close": float(r["stck_prpr"]), "volume": int(r["cntg_vol"])}
        earliest = min(r["stck_cntg_hour"] for r in rows)
        if earliest <= "090000":
            hour = None
            break
        boundary = dt.datetime.strptime(earliest, "%H%M%S")
        hour = (boundary - dt.timedelta(seconds=1)).strftime("%H%M%S")
    return [bars[k] for k in sorted(bars)], hour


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
    rows = {}
    if os.path.exists(path):
        with open(path) as file:
            rows = {r["date"]: r for r in json.load(file)}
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
    ap.add_argument("--min-bars", type=int, default=MIN_BARS, help=f"수집 완료 기준 분봉 수 (기본 {MIN_BARS})")
    args = ap.parse_args(argv)
    if args.min_bars < 1:
        ap.error("--min-bars는 1 이상이어야 한다")
    now = dt.datetime.now(KST)
    if in_market_hours(now) and not args.force and not args.dry_run:
        print("장중(평일 08:00-15:45)에는 KIS를 호출하지 않는다. --force로만 넘길 수 있다.", file=sys.stderr)
        return 2
    mpath = f"{HISTORY}/manifest.json"
    manifest = {"days": {}, "non_trading": []}
    if os.path.exists(mpath):
        with open(mpath) as file:
            manifest = json.load(file)
    with open(f"{DATA}/settings.json") as file:
        settings = json.load(file)
    codes = codes_union(settings)
    dates = dates_to_fetch(manifest, now, codes, args.min_bars)
    if args.dry_run:
        print("dates", [str(d) for d in dates])
        print("codes", codes)
        return 0
    if not dates:
        print("받을 날짜가 없다")
        return 0
    key, sec = secrets()
    kis = Kis(key, sec, paper_token(now, key, sec), settings)
    errors = []
    ipath = f"{HISTORY}/kospi200_daily.json"
    last_index = None
    if os.path.exists(ipath):
        with open(ipath) as file:
            last_index = max((r["date"] for r in json.load(file)), default=None)
    try:
        append_index(kis, dt.date.fromisoformat(last_index) + dt.timedelta(days=1) if last_index else INDEX_START, dates[-1], errors)
    except Exception as e:
        errors.append(f"index {e!r}")
    for d in dates:
        day, ymd, ddir = str(d), d.strftime("%Y%m%d"), f"{HISTORY}/{d}"
        for code in codes:
            day_entries = manifest["days"].get(day, {})
            entry = day_entries.get(code, {})
            if not needs_bars(entry, args.min_bars):
                continue
            p = f"{ddir}/{code}.json"
            saved = []
            start = LAST_BAR_HOUR
            if os.path.exists(p):
                with open(p) as file:
                    saved = json.load(file)
                start = entry.get("resume_hour", LAST_BAR_HOUR)
                if "resume_hour" not in entry and len(saved) >= args.min_bars:
                    manifest["days"].setdefault(day, {})[code] = summarize(saved)
                    wjson(mpath, manifest)
                    continue

            bars, resume = day_bars(kis, code, ymd, errors, start)
            if (not bars and resume is None and code == BASE_CODES[0] and not saved
                    and not any(entry.get("bars", 0) for entry in day_entries.values())):
                manifest["non_trading"].append(day)
                wjson(mpath, manifest)
                break
            by_time = {b["time"]: b for b in saved}
            by_time.update((b["time"], b) for b in bars)
            merged = [by_time[t] for t in sorted(by_time)]
            if merged != saved:
                os.makedirs(ddir, exist_ok=True)
                wjson(p, merged)

            summary = summarize(merged)
            if resume is not None:
                summary["resume_hour"] = resume
            elif start == LAST_BAR_HOUR and len(merged) < args.min_bars:
                # 요청 시각을 검증한 전체 조회만 비교하고 이전 방식의 완료 표시는 다시 확인한다.
                fingerprint = hashlib.sha256(json.dumps(bars, sort_keys=True).encode()).hexdigest()
                summary["verified_scan"] = fingerprint
                if fingerprint == entry.get("verified_scan"):
                    summary["settled"] = True
            manifest["days"].setdefault(day, {})[code] = summary
            wjson(mpath, manifest)
        print(d, {c: s["bars"] for c, s in manifest["days"].get(str(d), {}).items()}, "calls", kis.calls, flush=True)
    manifest["run_stats"] = {"calls": kis.calls, "errors": errors}
    wjson(mpath, manifest)
    print(json.dumps(manifest["run_stats"], ensure_ascii=False)[:3000])
    return 0


if __name__ == "__main__":
    sys.exit(main())
