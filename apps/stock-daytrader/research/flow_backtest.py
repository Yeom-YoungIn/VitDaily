"""전날 코스피 수급으로 다음 날 방향을 고르는 사전 등록 백테스트 (flow/PREREG.md)."""

import argparse
import datetime as dt
import json
from pathlib import Path
from urllib.parse import urlencode

import numpy as np
import pandas as pd

from daily_fetch import DATA, KST, Kis, paper_token, secrets, wjson
from indicator_combo import _load_daily, day_pnl

OUT = Path(DATA) / "research" / "flow"
Q = "/uapi/domestic-stock/v1/quotations/"
STOP, COST, WINDOW, HI, LO = 1.0, 0.13, 250, 0.7, 0.3
TRAIN, VALID = ("2010-01-01", "2021-12-31"), ("2022-01-01", "2026-12-21")


def _ok(v, what):
    if v.get("rt_cd") != "0":
        raise RuntimeError(f"{what} {v.get('msg_cd')} {v.get('msg1')}")
    return v.get("output") or []


def fetch_investor(kis, start):
    rows, end = {}, dt.datetime.now(KST).date()
    while end >= start:
        d = f"{end:%Y%m%d}"
        page = _ok(kis.get(Q + "inquire-investor-daily-by-market", "FHPTJ04040000", "?" + urlencode(dict(
            FID_COND_MRKT_DIV_CODE="U", FID_INPUT_ISCD="0001", FID_INPUT_DATE_1=d, FID_INPUT_ISCD_1="KSP",
            FID_INPUT_DATE_2=d, FID_INPUT_ISCD_2="0001"))), f"investor {d}")
        if not page:
            break
        for r in page:
            rows[r["stck_bsop_date"]] = r
        end = dt.datetime.strptime(min(r["stck_bsop_date"] for r in page), "%Y%m%d").date() - dt.timedelta(days=1)
    return [rows[k] for k in sorted(rows)]


def fetch_program(kis, start):
    rows, s = {}, start
    today = dt.datetime.now(KST).date()
    while s <= today:
        e = min(s + dt.timedelta(days=45), today)
        for r in _ok(kis.get(Q + "comp-program-trade-daily", "FHPPG04600001", "?" + urlencode(dict(
                FID_COND_MRKT_DIV_CODE="J", FID_MRKT_CLS_CODE="K", FID_INPUT_DATE_1=f"{s:%Y%m%d}",
                FID_INPUT_DATE_2=f"{e:%Y%m%d}"))), f"program {s}"):
            rows[r["stck_bsop_date"]] = r
        s = e + dt.timedelta(days=1)
    return [rows[k] for k in sorted(rows)]


def pct_rank(x: pd.Series) -> pd.Series:
    """D일 값에 대한 직전 WINDOW일(당일 포함) 백분위. 미래 값은 쓰지 않는다."""
    return x.rolling(WINDOW).apply(lambda w: (w <= w[-1]).mean(), raw=True)


def signals(flow: pd.DataFrame) -> dict:
    p = {k: pct_rank(flow[k]) for k in ("frgn", "orgn", "nabt")}
    raw = {
        "H1": (p["frgn"] >= HI, p["frgn"] <= LO),
        "H2": (p["orgn"] >= HI, p["orgn"] <= LO),
        "H3": (p["nabt"] >= HI, p["nabt"] <= LO),
        "H4": ((p["frgn"] >= HI) & (p["nabt"] >= HI), (p["frgn"] <= LO) & (p["nabt"] <= LO)),
    }
    # D-1 수급 → D일 매매: 하루 뒤로 민다
    return {h: {"up": u.shift(1, fill_value=False).astype(bool), "down": d.shift(1, fill_value=False).astype(bool)}
            for h, (u, d) in raw.items()}


def boot_p(x: np.ndarray, rng) -> float:
    means = rng.choice(x, (10_000, len(x))).mean(axis=1)
    return float((means <= 0).mean())


def run():
    inv = pd.DataFrame(json.loads((OUT / "investor.json").read_text()))
    prg = pd.DataFrame(json.loads((OUT / "program.json").read_text()))
    flow = pd.DataFrame({
        "frgn": inv.set_index("stck_bsop_date")["frgn_ntby_tr_pbmn"].astype(float),
        "orgn": inv.set_index("stck_bsop_date")["orgn_ntby_tr_pbmn"].astype(float),
    }).join(prg.set_index("stck_bsop_date")["nabt_smtn_ntby_tr_pbmn"].astype(float).rename("nabt"), how="inner")
    flow.index = pd.to_datetime(flow.index, format="%Y%m%d")
    up, down = _load_daily("069500", VALID[1]), _load_daily("114800", VALID[1])
    pnl = pd.DataFrame({"up": day_pnl(up, STOP, COST), "down": day_pnl(down, STOP, COST)}).dropna()
    missing = pnl.index.difference(flow.index)
    print(f"수급 {flow.index.min():%Y-%m-%d}~{flow.index.max():%Y-%m-%d} {len(flow)}일, "
          f"ETF 거래일 중 수급 없는 날 {len(missing[missing >= TRAIN[0]])}")
    sig = signals(flow.reindex(pnl.index))
    rng = np.random.default_rng(1)
    for name, (s, e) in (("학습", TRAIN), ("검증", VALID)):
        days = pnl.loc[s:e]
        print(f"\n[{name}] {s}~{e} {len(days)}일 | 매일 매수 거래당: 상승 {days.up.mean():+.4f}% 하락 {days.down.mean():+.4f}%")
        for h, sd in sig.items():
            for side in ("up", "down"):
                m = sd[side].loc[s:e]
                x = days[side][m].to_numpy()
                p = boot_p(x, rng) if name == "학습" and len(x) else float("nan")
                print(f"  {h} {side:4} 신호 {len(x):4}일({len(x)/len(days):5.1%}) 거래당 {x.mean():+.4f}% "
                      f"(비용 전 {x.mean()+COST:+.4f}%) 하루당 {x.sum()/len(days):+.4f}%" + (f" P(≤0)={p:.4f}" if name == "학습" else ""))


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("cmd", choices=["fetch", "run", "check"])
    cmd = ap.parse_args().cmd
    if cmd == "check":
        s = pd.Series(range(WINDOW + 5), dtype=float)
        r = pct_rank(s)
        assert r.iloc[:WINDOW - 1].isna().all() and r.iloc[-1] == 1.0
        s2 = s.copy(); s2.iloc[-1] = 1e9  # 마지막 값을 바꿔도 이전 백분위는 그대로여야 한다
        assert pct_rank(s2).iloc[:-1].equals(r.iloc[:-1])
        print("check ok")
    elif cmd == "fetch":
        now = dt.datetime.now(KST)
        if dt.time(7) <= now.time() < dt.time(15, 40):
            raise SystemExit("KIS 호출은 15:40 이후 또는 07:00 이전(KST)에만 한다")
        settings = json.loads((Path(DATA) / "settings.json").read_text())
        key, sec = secrets()
        kis = Kis(key, sec, paper_token(now, key, sec), settings)
        OUT.mkdir(parents=True, exist_ok=True)
        inv = fetch_investor(kis, dt.date(2009, 1, 1))
        wjson(str(OUT / "investor.json"), inv)
        print(f"investor {len(inv)}행 {inv[0]['stck_bsop_date']}~{inv[-1]['stck_bsop_date']}", flush=True)
        prg = fetch_program(kis, dt.date(2010, 1, 1))
        wjson(str(OUT / "program.json"), prg)
        print(f"program {len(prg)}행 {prg[0]['stck_bsop_date']}~{prg[-1]['stck_bsop_date']} 호출 {kis.calls}")
    else:
        run()


if __name__ == "__main__":
    main()
