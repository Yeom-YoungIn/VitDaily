"""사전 등록한 기간과 규칙으로 국장 일봉 조합을 평가한다."""

import argparse
from dataclasses import dataclass
import hashlib
from itertools import combinations
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Literal

import numpy as np
import pandas as pd

from conditions import CONDITIONS, matrix
from daily_fetch import DATA
from indicators import compute


Direction = Literal["up", "down"]
PREREG_PATH = Path(__file__).with_name("indicator_combo") / "prereg.json"
ETF_CODES = {"up": "069500", "down": "114800"}
RESULT_COLUMNS = ["combo", "mean", "ratio", "n"]


def day_pnl(etf: pd.DataFrame, stop_pct: float, cost_pct: float) -> pd.Series:
    stopped = etf["low"] <= etf["open"] * (1 - stop_pct / 100)
    close_return = (etf["close"] / etf["open"] - 1) * 100
    return close_return.mask(stopped, -stop_pct) - cost_pct


def _load_daily(code: str, end: str) -> pd.DataFrame:
    path = Path(DATA) / "research" / "daily_v" / f"{code}.json"
    rows = [row for row in json.loads(path.read_text()) if row["date"] <= end]
    if not rows:
        raise ValueError(f"{code} {end}까지의 일봉이 없다")
    daily = pd.DataFrame(rows).set_index("date")
    daily.index = pd.to_datetime(daily.index, format="%Y-%m-%d")
    return daily.sort_index()


def load_stage(name: Literal["stage1", "stage2"], prereg: dict) -> tuple[pd.DataFrame, pd.DataFrame]:
    registered_ids = "\n".join(sorted(condition.id for condition in CONDITIONS)).encode("utf-8")
    if prereg["conditions_sha256"] != hashlib.sha256(registered_ids).hexdigest():
        raise ValueError("사전 등록 conditions_sha256과 현재 조건 ID 해시가 일치하지 않는다")

    start, end = prereg[name]["start"], prereg[name]["end"]
    up = _load_daily(ETF_CODES["up"], end)
    down = _load_daily(ETF_CODES["down"], end)
    up_period, down_period = up.loc[start:], down.loc[start:]
    if up_period.empty or not up_period.index.equals(down_period.index):
        raise ValueError(f"{name}에 두 ETF의 공통 거래일이 없거나 거래일이 다르다")

    cond = matrix(compute(up)).loc[start:]
    pnl = pd.DataFrame({
        "up": day_pnl(up_period, prereg["stop_pct"], prereg["cost_pct"]),
        "down": day_pnl(down_period, prereg["stop_pct"], prereg["cost_pct"]),
    })
    return cond, pnl


@dataclass
class Counts:
    tested: int = 0
    passed: int = 0


def _candidate_masks(cond, direction, max_size, min_ratio, counts):
    days = len(cond)
    if not days:
        return
    eligible = sorted((condition for condition in CONDITIONS
                       if condition.id in cond and condition.direction in (direction, None)),
                      key=lambda condition: condition.id)
    frequent = []
    for condition in eligible:
        signal = cond[condition.id].to_numpy(dtype=bool)
        counts[1].tested += 1
        if np.count_nonzero(signal) / days >= min_ratio:
            counts[1].passed += 1
            frequent.append((condition, signal))

    for i, j in combinations(range(len(frequent)), 2):
        first, first_signal = frequent[i]
        second, second_signal = frequent[j]
        if first.indicator == second.indicator:
            continue
        directional = first.direction is not None or second.direction is not None
        if not directional and max_size == 2:
            continue
        pair_signal = first_signal & second_signal
        pair_n = np.count_nonzero(pair_signal)
        if directional:
            counts[2].tested += 1
        if pair_n / days < min_ratio:
            continue
        if directional:
            counts[2].passed += 1
            yield (first.id, second.id), pair_signal, pair_n

        if max_size == 3:
            for third, third_signal in frequent[j + 1:]:
                if third.indicator in (first.indicator, second.indicator):
                    continue
                if not directional and third.direction is None:
                    continue
                signal = pair_signal & third_signal
                n = np.count_nonzero(signal)
                counts[3].tested += 1
                if n / days >= min_ratio:
                    counts[3].passed += 1
                    yield (first.id, second.id, third.id), signal, n


def _rank(cond, returns, direction, max_size, min_ratio):
    if max_size not in (2, 3) or not 0 <= min_ratio <= 1:
        raise ValueError("조합 최대 크기는 2 또는 3, 신호 빈도 하한은 0 이상 1 이하여야 한다")
    if not np.isfinite(returns).all():
        raise ValueError(f"{direction} 일봉 손익에 유효하지 않은 값이 있다")
    counts = {size: Counts() for size in range(1, max_size + 1)}
    null_best = np.full(returns.shape[1] - 1, -np.inf)
    rows = []
    for combo, signal, n in _candidate_masks(cond, direction, max_size, min_ratio, counts):
        # 같은 신호일 집합에 실제 손익과 회차별 순열 손익을 함께 적용한다.
        means = returns[signal].sum(axis=0) / len(cond)
        np.maximum(null_best, means[1:], out=null_best)
        rows.append((combo, means[0], n / len(cond), n))
    ranked = pd.DataFrame(rows, columns=RESULT_COLUMNS).sort_values("mean", ascending=False, kind="stable")
    return ranked.reset_index(drop=True), counts, null_best


def search(cond: pd.DataFrame, pnl: pd.DataFrame, direction: Direction, max_size: int,
           min_ratio: float) -> pd.DataFrame:
    if not cond.index.equals(pnl.index):
        raise ValueError("조건과 손익의 날짜 인덱스가 다르다")
    returns = pnl[[direction]].to_numpy(dtype=float)
    ranked, _, _ = _rank(cond, returns, direction, max_size, min_ratio)
    return ranked


def _write_stage1(output: Path, top: dict, null: dict) -> None:
    output.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=output) as directory:
        pending = Path(directory)
        for direction, frame in top.items():
            frame.assign(combo=frame["combo"].map(json.dumps)).to_csv(pending / f"stage1_{direction}.csv", index=False)
        (pending / "stage1_null.json").write_text(json.dumps(null, indent=2, allow_nan=False) + "\n")
        for path in sorted(pending.iterdir()):
            path.replace(output / path.name)


def _run_stage1(prereg: dict, output: Path) -> None:
    paths = [output / filename for filename in ("stage1_up.csv", "stage1_down.csv", "stage1_null.json")]
    if any(path.exists() for path in paths):
        raise ValueError("이미 저장된 1단계 결과가 있다")
    cond, pnl = load_stage("stage1", prereg)
    days = len(cond)
    permutations = np.array([np.random.default_rng(prereg["seed"] + run).permutation(days)
                             for run in range(prereg["null_runs"])])
    top, null = {}, {}
    summaries = []
    for direction in ETF_CODES:
        actual = pnl[direction].to_numpy(dtype=float)
        returns = np.column_stack((actual, actual[permutations].T))
        ranked, counts, null_best = _rank(cond, returns, direction, prereg["max_size"], prereg["min_signal_ratio"])
        top[direction] = ranked.head(prereg["stage1_top"])
        null[direction] = null_best.tolist() if not ranked.empty else [None] * len(null_best)
        best = top[direction].iloc[0].to_dict() if not top[direction].empty else None
        cutoff = float(np.quantile(null_best, prereg["null_quantile"])) if best else None
        summaries.append({
            "direction": direction,
            "trading_days": days,
            "sizes": {size: {"tested": count.tested, "passed": count.passed} for size, count in counts.items()},
            "qualified": len(ranked),
            "top_count": len(top[direction]),
            "top_mean_range": [top[direction]["mean"].min(), best["mean"]] if best else None,
            "best": best,
            "null_cutoff": cutoff,
            "passed_null": best is not None and best["mean"] > cutoff,
        })
    _write_stage1(output, top, null)
    print(f"조건 {cond.shape[1]}개, 평가일 {cond.index[0].date()}~{cond.index[-1].date()}")
    for summary in summaries:
        print(json.dumps(summary, ensure_ascii=False))
    if any(not summary["passed_null"] for summary in summaries):
        print("가짜 1위 분포의 95% 지점을 넘지 못한 방향이 있어 2단계 전에 멈춘다.")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage", choices=("stage1",))
    parser.parse_args(argv)
    prereg = json.loads(PREREG_PATH.read_text())
    _run_stage1(prereg, Path(DATA) / "research" / "indicator_combo")


if __name__ == "__main__":
    main()
