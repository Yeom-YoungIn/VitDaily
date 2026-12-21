"""KIS 모의 서버에서 거래량을 포함한 수정주가 일봉을 수집한다."""

import argparse
import datetime as dt
import json
from pathlib import Path
import sys
from urllib.parse import urlencode


sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from kis_history import DATA, KST, Kis, paper_token, secrets, wjson


def parse_daily(rows: list[dict]) -> list[dict]:
    by_date = {}
    for row in rows:
        if not (day := row.get("stck_bsop_date")):
            continue
        day = dt.date.fromisoformat(day).isoformat()
        by_date[day] = {
            "date": day,
            "open": float(row["stck_oprc"]),
            "high": float(row["stck_hgpr"]),
            "low": float(row["stck_lwpr"]),
            "close": float(row["stck_clpr"]),
            "volume": int(row["acml_vol"]),
            "value": int(row["acml_tr_pbmn"]),
        }
    return [by_date[day] for day in sorted(by_date)]


def fetch(kis: Kis, code: str, start: dt.date, end: dt.date) -> list[dict]:
    pages = []
    while end >= start:
        query = urlencode({"FID_COND_MRKT_DIV_CODE": "J", "FID_INPUT_ISCD": code,
                           "FID_INPUT_DATE_1": f"{start:%Y%m%d}", "FID_INPUT_DATE_2": f"{end:%Y%m%d}",
                           "FID_PERIOD_DIV_CODE": "D", "FID_ORG_ADJ_PRC": "0"})
        response = kis.get("/uapi/domestic-stock/v1/quotations/inquire-daily-itemchartprice",
                           "FHKST03010100", f"?{query}")
        if response.get("rt_cd") != "0":
            raise RuntimeError(f"{code} {end} {response.get('msg_cd')} {response.get('msg1')}")
        page = [row for row in parse_daily(response["output2"] or [])
                if start.isoformat() <= row["date"] <= end.isoformat()]
        if not page:
            break
        pages.append(page)
        end = dt.date.fromisoformat(page[0]["date"]) - dt.timedelta(days=1)
    return [row for page in reversed(pages) for row in page]


def summarize(code: str, rows: list[dict], previous: Path) -> None:
    positive = sum(row["volume"] > 0 for row in rows) / len(rows)
    print(f"{code}: {len(rows)}행 {rows[0]['date']}~{rows[-1]['date']}, volume > 0 {positive:.4%}", flush=True)
    if not previous.exists():
        print(f"{code}: 기존 일봉 파일 없음", flush=True)
        return
    old_close = {row["date"]: row["close"] for row in json.loads(previous.read_text()) if row["close"] > 0}
    ratios = [(row["date"], row["close"] / old_close[row["date"]]) for row in rows if row["date"] in old_close]
    if ratios:
        values = [ratio for _, ratio in ratios]
        print(f"{code}: 신규/기존 종가 {len(ratios)}일, 최소 {min(values):.8f}, 최대 {max(values):.8f}, "
              f"첫날 {ratios[0][0]} {ratios[0][1]:.8f}, 마지막날 {ratios[-1][0]} {ratios[-1][1]:.8f}, "
              f"동일 종가 {values.count(1.0)}일", flush=True)
    else:
        print(f"{code}: 비교 가능한 공통 거래일 없음", flush=True)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("codes", nargs="+")
    args = parser.parse_args(argv)
    if any(len(code) != 6 or not code.isascii() or not code.isdigit() for code in args.codes):
        parser.error("종목 코드는 숫자 6자리여야 한다")
    now = dt.datetime.now(KST)
    if dt.time(7) <= now.time() < dt.time(15, 40):
        parser.error("KIS 호출은 15:40 이후 또는 07:00 이전(KST)에만 가능하다")
    settings = json.loads((Path(DATA) / "settings.json").read_text())
    key, sec = secrets()
    kis = Kis(key, sec, paper_token(now, key, sec), settings)
    research = Path(DATA) / "research"
    output = research / "daily_v"
    for code in args.codes:
        rows = fetch(kis, code, dt.date(2009, 12, 1), now.date())
        if not rows:
            raise RuntimeError(f"{code} 일봉 응답이 비어 있다")
        output.mkdir(parents=True, exist_ok=True)
        wjson(str(output / f"{code}.json"), rows)
        summarize(code, rows, research / "daily" / f"{code}.json")


if __name__ == "__main__":
    main()
