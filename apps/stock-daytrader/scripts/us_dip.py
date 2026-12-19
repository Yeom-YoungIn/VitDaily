#!/usr/bin/env python3
"""미장 저가 마감 반등 모의 기록기(가상 손익만 기록, 주문 없음, 표준 라이브러리만).

QQQ가 그날 고저폭 하단에서 마감하면 다음 거래일 시가에 TQQQ를 사고, 상단에서 마감하면 다음 거래일 시가에 판다.
매번 일봉으로 시작일부터 다시 계산하므로 하루 빠져도 다음 실행에서 이어진다.

사용: python3 scripts/us_dip.py
"""
import datetime as dt, http.client, json, os, sys, urllib.request
from zoneinfo import ZoneInfo

from kis_history import DATA, KST, Kis, in_market_hours, keychain, paper_token, secrets, wjson

OUT = f"{DATA}/research/us-dip"
NY = ZoneInfo("America/New_York")
CLOSED_AFTER = dt.time(16, 30)
LEVERAGE = 3  # TQQQ 배율(비교용 QQQ 비중 계산)
DEFAULTS = {"start": "2026-12-21", "cash": 1000.0, "fee": 0.001, "weight": 1 / 3, "buy_below": 0.2, "sell_above": 0.8}


def completed(rows, now):
    """장이 끝난 날의 봉만 남긴다."""
    n = now.astimezone(NY)
    last = n.date() if n.time() >= CLOSED_AFTER else n.date() - dt.timedelta(days=1)
    return [r for r in rows if r["date"] <= str(last)]


def merge(old, new):
    """새 응답으로 덮어쓴다. 분할로 수정주가가 바뀌면 응답보다 오래된 봉도 같은 비율로 맞춘다."""
    before = {r["date"]: r["close"] for r in old}
    ratio = next((r["close"] / before[r["date"]] for r in new if r["date"] in before), 1.0)
    scaled = [{**r, **{k: r[k] * ratio for k in ("open", "high", "low", "close")}} for r in old]
    rows = {r["date"]: r for r in scaled + new}
    return [rows[d] for d in sorted(rows)]


def replay(qqq, tqqq, cfg):
    t_by_date = {r["date"]: r for r in tqqq}
    cash, shares, entry, signal = cfg["cash"], 0.0, None, None
    days, trades = [], []
    for q in qqq:
        t = t_by_date.get(q["date"])
        if q["date"] < cfg["start"] or t is None:
            continue
        if signal == "buy":
            amount = cash * cfg["weight"]
            shares, entry = amount / (t["open"] * (1 + cfg["fee"])), {"date": q["date"], "price": t["open"]}
            cash -= amount
        elif signal == "sell":
            got, paid = shares * t["open"] * (1 - cfg["fee"]), shares * entry["price"] * (1 + cfg["fee"])
            trades.append({"buy_date": entry["date"], "buy_price": entry["price"], "sell_date": q["date"],
                           "sell_price": t["open"], "shares": shares, "pnl": got - paid})
            cash, shares, entry = cash + got, 0.0, None
        span = q["high"] - q["low"]
        ibs = (q["close"] - q["low"]) / span if span > 0 else 0.5
        signal = None
        if shares and ibs > cfg["sell_above"]:
            signal = "sell"
        elif not shares and ibs < cfg["buy_below"]:
            signal = "buy"
        days.append({"date": q["date"], "ibs": ibs, "signal": signal, "shares": shares, "entry": entry,
                     "close": t["close"], "qqq_close": q["close"], "equity": cash + shares * t["close"]})
    return {"days": days, "trades": trades}


def same_exposure_hold(days, cash):
    """같은 평균 투자 비중으로 QQQ를 보유했을 때의 자산."""
    weight = sum(LEVERAGE * d["shares"] * d["close"] / d["equity"] for d in days) / len(days) if days else 0.0
    for a, b in zip(days, days[1:]):
        cash *= 1 + weight * (b["qqq_close"] / a["qqq_close"] - 1)
    return cash


def message(d, cfg, latest):
    head = f"🧪 *미장 저가 마감 반등 · 모의*\n{d['date']} 마감: "
    if d["signal"] == "buy":
        plan = "가상 매수합니다" if latest else "가상 매수한 것으로 기록했습니다(지난 신호)"
        return head + f"*매수 신호* (QQQ 하루 변동폭의 하위 {d['ibs'] * 100:.0f}% 위치)\n다음 거래일 시가에 TQQQ를 자산의 {cfg['weight'] * 100:.0f}% {plan}. 그날 자산 ${d['equity']:,.2f}"
    plan = "가상 매도합니다" if latest else "가상 매도한 것으로 기록했습니다(지난 신호)"
    change = (d["close"] / d["entry"]["price"] - 1) * 100
    return head + (f"*매도 신호* (QQQ 하루 변동폭의 상위 {(1 - d['ibs']) * 100:.0f}% 위치)\n다음 거래일 시가에 TQQQ를 전량 {plan}. "
                   f"{d['entry']['date']} ${d['entry']['price']:,.2f} 매수 → 종가 ${d['close']:,.2f} ({change:+.2f}%, 수수료 전)")


def notify(days, state, send, cfg=DEFAULTS):
    """아직 안 보낸 신호를 날짜순으로 보낸다. 실패하면 멈추고 다음 실행에서 다시 보낸다."""
    done = state.get("notified", "")
    for d in days:
        if d["date"] <= done:
            continue
        if d["signal"]:
            try:
                send(message(d, cfg, d is days[-1]))
            except (OSError, http.client.HTTPException) as e:
                print(f"Slack 전송 실패({d['date']}): {type(e).__name__}", flush=True)  # URL이 비밀이라 종류만 남긴다
                break
        done = d["date"]
    return {**state, "notified": done}


def slack(text, timeout):
    url = keychain().get("slack_webhook")
    if not url:
        raise OSError("Slack Webhook 미등록")
    req = urllib.request.Request(url, data=json.dumps({"text": text}).encode(), headers={"content-type": "application/json"})
    with urllib.request.urlopen(req, timeout=timeout):
        pass


def read(path, default):
    if not os.path.exists(path):
        return default
    with open(path) as file:
        return json.load(file)


def fetch(kis, symbol):
    """수정주가 일봉 최근 100개."""
    v = kis.get("/uapi/overseas-price/v1/quotations/dailyprice", "HHDFS76240000",
                f"?AUTH=&EXCD=NAS&SYMB={symbol}&GUBN=0&BYMD=&MODP=1")
    rows = [{"date": f"{r['xymd'][:4]}-{r['xymd'][4:6]}-{r['xymd'][6:]}", "open": float(r["open"]), "high": float(r["high"]),
             "low": float(r["low"]), "close": float(r["clos"])} for r in v.get("output2") or []
            if r.get("xymd") and all(float(r.get(k) or 0) > 0 for k in ("open", "high", "low", "clos"))]
    if v.get("rt_cd") != "0" or not rows:
        sys.exit(f"{symbol} 일봉 조회 실패: {v.get('msg_cd')} {v.get('msg1')}")
    return rows


def main():
    now = dt.datetime.now(KST)
    if in_market_hours(now):
        sys.exit("장중에는 KIS를 호출하지 않는다(08:00–15:45 KST). 다음 실행에서 이어서 계산한다.")
    os.makedirs(OUT, exist_ok=True)
    settings = read(f"{DATA}/settings.json", {})
    cfg = {**DEFAULTS, **read(f"{OUT}/config.json", {})}
    key, sec = secrets()
    kis = Kis(key, sec, paper_token(now, key, sec), settings)
    bars = read(f"{OUT}/daily.json", {})
    for symbol in ("QQQ", "TQQQ"):
        bars[symbol] = merge(bars.get(symbol, []), completed(fetch(kis, symbol), now))
    wjson(f"{OUT}/daily.json", bars)
    result = replay(bars["QQQ"], bars["TQQQ"], cfg)
    days = result["days"]
    summary = {"equity": days[-1]["equity"] if days else cfg["cash"], "same_exposure_hold": same_exposure_hold(days, cfg["cash"]),
               "trades": len(result["trades"]), "last_bar": bars["QQQ"][-1]["date"]}
    wjson(f"{OUT}/result.json", {"updated_at": now.isoformat(timespec="seconds"), "config": cfg, "summary": summary, **result})
    timeout = settings.get("slack_timeout_ms", 5000) / 1000
    state = read(f"{OUT}/state.json", {})
    wjson(f"{OUT}/state.json", notify(days, state, lambda text: slack(text, timeout), cfg))
    print(json.dumps({"at": now.isoformat(timespec="seconds"), **summary, "signal": days[-1]["signal"] if days else None}, ensure_ascii=False))


if __name__ == "__main__":
    main()
