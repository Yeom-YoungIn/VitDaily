"""돌파15 보유 중 차트 지표의 하락 조건이 뜨면 다음 분봉 시가에 파는 조기 매도 백테스트.

기준 체결은 실제 엔진 재생(src-tauri/examples/exit_fills.rs)에서 받는다. 사전 등록: early_exit/PREREG.md
실행: python early_exit.py <fills.jsonl> [--baseline] > result.csv
"""

import json
import sys
from pathlib import Path

import numpy as np
import pandas as pd

from conditions import CONDITIONS
from indicators import compute

HISTORY = Path.home() / "Library/Application Support/stock-daytrader/history"
CODES = {"up": "069500", "down": "114800"}
WARMUP_DAYS, TRAIN_END = 20, "2026-08-20"
EXPECTED_MISSING = {"2026-01-02", "2026-03-05", "2026-06-08", "2026-07-31", "2026-11-06", "2026-11-19",
                    "2026-12-11", "2026-12-14", "2026-12-15", "2026-12-16"}
TIMEFRAMES = (1, 5)
BOOT, SEED = 10_000, 20261222


def load_bars(code):
    frames = []
    for day in sorted(p for p in HISTORY.iterdir() if p.is_dir()):
        path = day / f"{code}.json"
        if path.exists() and (bars := json.loads(path.read_text())):
            df = pd.DataFrame(bars)
            df["date"] = day.name
            frames.append(df)
    df = pd.concat(frames, ignore_index=True)
    df["value"] = df["close"] * df["volume"]  # shortcut: 분봉 거래대금이 없어 종가×거래량으로 대신함
    return df


def first15_complete(bars):
    minutes = bars.groupby("date")["time"].apply(lambda t: {f"09:{m:02d}:00" for m in range(15)} <= set(t))
    return set(minutes[minutes].index)


def resample(bars, minutes):
    """날짜별로 `minutes`분 봉을 만들고, 신호 시각은 그 봉의 마지막 1분봉 시각으로 둔다."""
    if minutes == 1:
        return bars.assign(signal_time=bars["time"])
    m = bars["time"].str[:2].astype(int) * 60 + bars["time"].str[3:5].astype(int)
    keyed = bars.assign(bucket=m // minutes)
    return keyed.groupby(["date", "bucket"], sort=True).agg(
        open=("open", "first"), high=("high", "max"), low=("low", "min"), close=("close", "last"),
        volume=("volume", "sum"), value=("value", "sum"), signal_time=("time", "last")).reset_index()


def signal_times(bars, minutes):
    """조건 ID → 날짜 → 그 조건이 참인 신호 시각 목록(정렬)."""
    frame = resample(bars, minutes).reset_index(drop=True)
    ind = compute(frame[["open", "high", "low", "close", "volume", "value"]])
    out = {}
    for cond in (c for c in CONDITIONS if c.direction == "down"):
        hit = cond.rule(ind).fillna(False).to_numpy(bool)
        sub = frame.loc[hit, ["date", "signal_time"]]
        out[cond.id] = sub.groupby("date")["signal_time"].apply(list).to_dict()
    return out


def trade_pnl(qty, buy, sell, fee):
    return qty * (sell - buy) - fee * qty * (buy + sell)


def early_pnl(row, day_bars, times, slip):
    """신호가 기준 매도보다 먼저 뜨면 다음 분봉 시가에 판 손익, 아니면 기준 손익."""
    fills = row["fills"]
    if not fills:
        return row["pnl"]
    buy, sell = fills[0], fills[1]
    for t in times:
        if t < buy["time"]:
            continue
        later = day_bars[day_bars["time"] > t]
        if later.empty or later.iloc[0]["time"] >= sell["time"]:
            break
        price = later.iloc[0]["open"] * (1 - slip / 100)
        return trade_pnl(buy["qty"], buy["price"], price, row["fee_rate"])
    return row["pnl"]


def boot_ci(values, rng):
    idx = rng.integers(0, len(values), (BOOT, len(values)))
    means = values[idx].mean(axis=1)
    return np.percentile(means, [2.5, 97.5]), (means <= 0).mean()


def breakeven(pnl, correct, traded):
    win, loss = pnl[correct & traded].mean(), pnl[~correct & traded].mean()
    return -loss / (win - loss) if win > loss else float("nan")


def main():
    fills_path, baseline_only = sys.argv[1], "--baseline" in sys.argv
    slip = float(Path(fills_path).stem.split("_")[-1])
    rows = [json.loads(line) for line in open(fills_path)]
    for r in rows:
        assert len(r["fills"]) in (0, 2), r  # 돌파15는 하루 한 번 사고 판다
        if r["fills"]:
            b, s = r["fills"]
            assert abs(trade_pnl(b["qty"], b["price"], s["price"], r["fee_rate"]) - r["pnl"]) < 1e-6, r

    bars = {d: load_bars(c) for d, c in CODES.items()}
    complete = first15_complete(bars["up"]) & first15_complete(bars["down"])
    all_days = sorted(set(bars["up"]["date"]) & set(bars["down"]["date"]))
    assert set(all_days) - complete == EXPECTED_MISSING, sorted(set(all_days) - complete)
    eval_days = sorted(complete)[WARMUP_DAYS:]
    assert len(eval_days) == 232, len(eval_days)
    train = np.array([d <= TRAIN_END for d in eval_days])
    rng = np.random.default_rng(SEED)

    print("direction,timeframe,condition,indicator,train_mean,valid_mean,valid_ci_lo,valid_ci_hi,"
          "diff_ci_lo,diff_ci_hi,p_not_better,valid_exits,valid_correct_mean,valid_wrong_mean,valid_breakeven")
    for direction, code in CODES.items():
        by_day = {r["date"]: r for r in rows if r["regime"] == direction}
        day_bars = {d: g for d, g in bars[direction].groupby("date")}
        correct = np.array([by_day[d]["actual"] == direction for d in eval_days])
        traded = np.array([bool(by_day[d]["fills"]) for d in eval_days])
        base = np.array([by_day[d]["pnl"] for d in eval_days])

        def line(tf, cid, ind, pnl, exits):
            v, vb = pnl[~train], base[~train]
            ci, _ = boot_ci(v, rng)
            dci, p_not = boot_ci(v - vb, rng)
            print(f"{direction},{tf},{cid},{ind},{pnl[train].mean():.0f},{v.mean():.0f},{ci[0]:.0f},{ci[1]:.0f},"
                  f"{dci[0]:.0f},{dci[1]:.0f},{p_not:.3f},{exits},{v[correct[~train]].mean():.0f},"
                  f"{v[~correct[~train]].mean():.0f},{breakeven(v, correct[~train], traded[~train]):.3f}")

        line("-", "baseline", "-", base, 0)
        if baseline_only:
            continue
        for tf in TIMEFRAMES:
            sigs = signal_times(bars[direction], tf)
            for cond in (c for c in CONDITIONS if c.direction == "down"):
                pnl = np.array([early_pnl(by_day[d], day_bars[d], sigs[cond.id].get(d, []), slip) for d in eval_days])
                exits = int(((pnl != base) & ~train).sum())
                line(tf, cond.id, cond.indicator, pnl, exits)
            sys.stdout.flush()


if __name__ == "__main__":
    main()
