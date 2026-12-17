#!/usr/bin/env python3
"""횡보 예측 지표 그림자 기록. 판단 모델에게는 보여주지 않고 매일 확률만 남긴다(2027-01 재검토).

사용:
  python shadow_sideways.py fit   # 2010~2019로 모델을 학습해 고정 저장(검증 때와 같은 방식)
  python shadow_sideways.py run   # 일봉 갱신 후 오늘(KST) 예측을 predictions.jsonl에 한 줄 추가

목표: KOSPI200 |종가/시가-1| < 0.5% 인 날. D일 예측에는 D 이전 데이터만 쓴다.
"""
import datetime as dt, json, os, pickle, sys, warnings

import numpy as np
import pandas as pd

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "scripts"))
from kis_history import DATA, KST, Kis, in_market_hours, paper_token, secrets, wjson  # noqa: E402

DAILY = f"{DATA}/research/daily"
OUT = f"{DATA}/research/shadow"
TRAIN_END = "2019-12-31"
SERIES = {"kospi200": ("index", "U", "2001"), "vkospi": ("index", "U", "0503"),
          "spx": ("ovrs", "N", "SPX"), "sox": ("ovrs", "N", "SOX"), "usdkrw": ("ovrs", "X", "FX@KRW")}
API = {"index": ("/uapi/domestic-stock/v1/quotations/inquire-daily-indexchartprice", "FHKUP03500100"),
       "ovrs": ("/uapi/overseas-price/v1/quotations/inquire-daily-chartprice", "FHKST03030100")}
LOG_COLS = ["rng1", "rng5", "rng20", "rng_ratio", "vk", "spx_rng", "sox_rng"]
BASE = ["l_rng1", "l_rng5", "l_rng20", "l_rng_ratio", "oc1", "oc1_abs", "cc1", "cc1_abs", "l_vk", "vk_chg", "vk_rel",
        "spx_ret", "spx_ret_abs", "l_spx_rng", "sox_ret", "sox_ret_abs", "l_sox_rng", "usdkrw_ret", "usdkrw_ret_abs",
        "dow0", "dow1", "dow2", "dow3", "dow4", "expiry"]
TREE = [c for c in BASE if not c.startswith("dow")] + ["dow"]


def load(name):
    df = pd.DataFrame(json.load(open(f"{DAILY}/{name}.json")))
    df["date"] = pd.to_datetime(df["date"])
    return df.set_index("date").astype(float)


def features(raw, dates):
    """dates 각 날짜 D의 입력. D 이후 행은 잘라내고 shift(1)로 D-1까지만 쓴다."""
    last = max(dates)
    k = raw["kospi200"].loc[raw["kospi200"].index < last]
    k = k.reindex(k.index.union(pd.DatetimeIndex(dates)))  # 예측일 자리(값 없음)
    v = raw["vkospi"].reindex(k.index)
    f = pd.DataFrame(index=k.index)
    rng = (k.high - k.low) / k.open * 100
    f["rng1"] = rng.shift(1)
    f["rng5"] = rng.rolling(5).mean().shift(1)
    f["rng20"] = rng.rolling(20).mean().shift(1)
    f["rng_ratio"] = f.rng1 / f.rng20
    f["oc1"] = (k.close / k.open - 1).shift(1) * 100
    f["oc1_abs"] = f.oc1.abs()
    f["cc1"] = (k.close / k.close.shift() - 1).shift(1) * 100
    f["cc1_abs"] = f.cc1.abs()
    f["vk"] = v.close.shift(1)
    f["vk_chg"] = (v.close / v.close.shift() - 1).shift(1) * 100
    f["vk_rel"] = (v.close / v.close.rolling(250, min_periods=60).median()).shift(1)
    for n in ["spx", "sox", "usdkrw"]:
        u = raw[n].loc[raw[n].index < last]  # 미국 날짜 d 값은 한국 d+1부터 쓴다
        s = pd.DataFrame({n + "_ret": (u.close / u.close.shift() - 1) * 100, n + "_rng": (u.high - u.low) / u.open * 100})
        s.index = s.index + pd.Timedelta(days=1)
        f = f.join(s.reindex(f.index.union(s.index)).ffill().reindex(f.index))
    for n in ["usdkrw", "spx", "sox"]:
        f[n + "_ret_abs"] = f[n + "_ret"].abs()
    f["dow"] = f.index.dayofweek
    for d in range(5):
        f[f"dow{d}"] = (f.dow == d).astype(int)
    exp = set()
    for (y, m), g in pd.Series(f.index, index=f.index).groupby([f.index.year, f.index.month]):
        th = [d for d in pd.date_range(f"{y}-{m:02d}-01", periods=31) if d.month == m and d.weekday() == 3][1]
        c = g[g <= th]
        if len(c):
            exp.add(c.iloc[-1])
    f["expiry"] = f.index.isin(list(exp)).astype(int)
    for c in LOG_COLS:
        f["l_" + c] = np.log(f[c].clip(lower=1e-3))
    pk = np.log(k.high / k.low) * 100  # Parkinson 대용
    s = np.log(pk)
    f["har_d"], f["har_w"], f["har_m"] = s.shift(1), s.rolling(5).mean().shift(1), s.rolling(22).mean().shift(1)
    return f.loc[pd.DatetimeIndex(dates)]


def target(raw, dates):
    k = raw["kospi200"].reindex(pd.DatetimeIndex(dates))
    return ((k.close / k.open - 1).abs() < 0.005).astype(int)


def returns(raw, before):
    k = raw["kospi200"].loc[raw["kospi200"].index < before]
    return (k.close / k.close.shift() - 1).dropna() * 100


def garch_sigma(r, params, o):
    from arch import arch_model
    res = arch_model(r, mean="Constant", vol="GARCH", p=1, o=o, q=1).fix(params)
    return float(np.sqrt(res.forecast(horizon=1, reindex=False).variance.iloc[-1, 0]))  # r 다음 날 예측


def fit():
    from arch import arch_model
    import lightgbm as lgb
    from sklearn.linear_model import LogisticRegression
    from sklearn.metrics import log_loss
    from sklearn.model_selection import TimeSeriesSplit
    from sklearn.pipeline import make_pipeline
    from sklearn.preprocessing import StandardScaler
    warnings.filterwarnings("ignore")
    raw = {n: load(n) for n in SERIES}
    days = raw["kospi200"].loc[:TRAIN_END].index
    f = features(raw, list(days))
    f["y"] = target(raw, days)
    tr = f.dropna()
    tscv = TimeSeriesSplit(5)

    def cv(make, X, y):
        return np.mean([log_loss(y.iloc[b], make().fit(X.iloc[a], y.iloc[a]).predict_proba(X.iloc[b])[:, 1])
                        for a, b in tscv.split(X)])

    logit = lambda C: (lambda: make_pipeline(StandardScaler(), LogisticRegression(C=C, max_iter=2000)))
    gbm = lambda p: (lambda: lgb.LGBMClassifier(verbose=-1, n_estimators=p[0], learning_rate=p[1], num_leaves=p[2], min_child_samples=p[3],
                                                subsample=.8, subsample_freq=1, colsample_bytree=.8, random_state=0))
    best_c = min([.001, .003, .01, .03, .1, .3, 1, 3], key=lambda C: cv(logit(C), tr[BASE], tr.y))
    grid = [(n, lr, l, mc) for n in [100, 300, 600] for lr in [.01, .03] for l in [4, 8, 16] for mc in [50, 150]]
    best_g = min(grid, key=lambda g: cv(gbm(g), tr[TREE], tr.y))
    models = {"logit": logit(best_c)().fit(tr[BASE], tr.y), "lgbm": gbm(best_g)().fit(tr[TREE], tr.y),
              "params": {"logit_C": best_c, "lgbm": best_g}}
    # HAR: 로그 Parkinson을 최소제곱으로 적합하고, 예측 변동성을 로지스틱으로 확률 보정
    hx = tr[["har_d", "har_w", "har_m"]]
    s = np.log(np.log(raw["kospi200"].high / raw["kospi200"].low) * 100).reindex(tr.index)
    b = np.linalg.lstsq(np.c_[np.ones(len(hx)), hx.values], s.values, rcond=None)[0]
    vol = np.exp(np.c_[np.ones(len(hx)), hx.values] @ b)
    models["har"] = (b, LogisticRegression(C=1e6).fit(np.log(vol).reshape(-1, 1), tr.y))
    r = returns(raw, pd.Timestamp("2020-01-01"))
    for name, o in [("garch", 0), ("gjr", 1)]:
        res = arch_model(r, mean="Constant", vol="GARCH", p=1, o=o, q=1).fit(disp="off")
        sig = np.sqrt(res.forecast(horizon=1, start=r.index[0], reindex=True).variance["h.1"]).shift(1).reindex(tr.index)
        ok = sig.notna()
        models[name] = (res.params, o, LogisticRegression(C=1e6).fit(np.log(sig[ok]).values.reshape(-1, 1), tr.y[ok]))
    os.makedirs(OUT, exist_ok=True)
    with open(f"{OUT}/models.pkl", "wb") as file:
        pickle.dump(models, file)
    print("저장", f"{OUT}/models.pkl", models["params"], "학습", len(tr), "일")


def predict(models, raw, day):
    """day의 각 모델 횡보 확률. 입력이 비면 그 모델은 None."""
    x = features(raw, [day]).iloc[[0]]
    out = {"inputs": {c: (None if pd.isna(x[c].iloc[0]) else round(float(x[c].iloc[0]), 4)) for c in LOG_COLS}}
    p = lambda fn: None if fn is None else round(float(fn), 4)
    out["logit"] = p(None if x[BASE].isna().any(axis=None) else models["logit"].predict_proba(x[BASE])[0, 1])
    out["lgbm"] = p(None if x[TREE].isna().any(axis=None) else models["lgbm"].predict_proba(x[TREE])[0, 1])
    hx = x[["har_d", "har_w", "har_m"]]
    if hx.isna().any(axis=None):
        out["har"] = None
    else:
        b, cal = models["har"]
        vol = float(np.exp(np.r_[1, hx.values[0]] @ b))
        out["har"], out["har_vol"] = p(cal.predict_proba([[np.log(vol)]])[0, 1]), round(vol, 4)
    r = returns(raw, day)
    for name in ["garch", "gjr"]:
        params, o, cal = models[name]
        sig = garch_sigma(r, params, o)
        out[name], out[name + "_sigma"] = p(cal.predict_proba([[np.log(sig)]])[0, 1]), round(sig, 4)
    return out


def parse(row):
    d = row.get("stck_bsop_date")
    pick = lambda suf: next((row[k] for k in row if k.endswith(suf) and "prdy" not in k and row[k] not in ("", None)), None)
    o, h, l, c = pick("_oprc"), pick("_hgpr"), pick("_lwpr"), pick("_prpr") or pick("_clpr")
    if not d or None in (o, h, l, c):
        return None
    return {"date": f"{d[:4]}-{d[4:6]}-{d[6:]}", "open": float(o), "high": float(h), "low": float(l), "close": float(c)}


def refresh(kis, today):
    """각 시계열의 마지막 날짜 10일 전부터 오늘 전날까지 다시 받아 덮어쓴다(장중에 받은 미완성 행 교체)."""
    for name, (kind, market, code) in SERIES.items():
        path = f"{DAILY}/{name}.json"
        rows = {r["date"]: r for r in json.load(open(path))}
        start = dt.date.fromisoformat(max(rows)) - dt.timedelta(days=10)
        end = today - dt.timedelta(days=1)
        v = kis.get(API[kind][0], API[kind][1], f"?FID_COND_MRKT_DIV_CODE={market}&FID_INPUT_ISCD={code}"
                    f"&FID_INPUT_DATE_1={start:%Y%m%d}&FID_INPUT_DATE_2={end:%Y%m%d}&FID_PERIOD_DIV_CODE=D")
        if v.get("rt_cd") != "0":
            print(f"{name}: 갱신 실패 {v.get('msg_cd')} {v.get('msg1')}", flush=True)
            continue
        got = [p for p in map(parse, v.get("output2") or []) if p and str(start) <= p["date"] <= str(end)]
        rows.update({p["date"]: p for p in got})
        wjson(path, [rows[k] for k in sorted(rows)])
        print(f"{name}: {len(got)}행 갱신, 마지막 {max(rows)}", flush=True)


def run():
    warnings.filterwarnings("ignore")
    now = dt.datetime.now(KST)
    today = now.date()
    if today.weekday() >= 5:
        return print("주말이라 건너뜀")
    if in_market_hours(now):
        sys.exit("장중에는 KIS를 호출하지 않는다(08:00–15:45 KST). 장 시작 전에 실행한다.")
    path = f"{OUT}/predictions.jsonl"
    if os.path.exists(path) and any(json.loads(line)["date"] == str(today) for line in open(path)):
        return print("오늘 예측이 이미 있음")
    key, sec = secrets()
    refresh(Kis(key, sec, paper_token(now, key, sec), json.load(open(f"{DATA}/settings.json"))), today)
    with open(f"{OUT}/models.pkl", "rb") as file:
        models = pickle.load(file)
    raw = {n: load(n) for n in SERIES}
    out = {"date": str(today), "written_at": now.isoformat(timespec="seconds"), "trained_through": TRAIN_END,
           "last_kospi200": str(raw["kospi200"].index.max().date()), **predict(models, raw, pd.Timestamp(today))}
    with open(path, "a") as file:
        file.write(json.dumps(out, ensure_ascii=False) + "\n")
    print(json.dumps(out, ensure_ascii=False))


if __name__ == "__main__":
    {"fit": fit, "run": run}[sys.argv[1] if len(sys.argv) > 1 else "run"]()
