import { useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import {
  CandlestickSeries, createChart, HistogramSeries, LineSeries, LineStyle,
  type IChartApi, type IPriceLine, type ISeriesApi, type Time, type UTCTimestamp,
} from "lightweight-charts";
import { shiftHm } from "../../clock";
import type { ChartView, Market } from "../../types";
import { isUsZone } from "../../market";
import { number, shares, signedPct, tone, won } from "../../pages/screenControls";
import { Card } from "../common/Card";
import { useThemeVersion } from "../../theme";
import { createTradeLabels } from "./tradeLabels";

type Kind = "candle" | "line";
const kindStorageKey = "autotrade.minute-chart-kind";

/** 장 시간(분)과 축 눈금 시각. 기본은 국장 09:00–15:30. */
export interface ChartSession { open: number; close: number; hours: number[] }
const krSession: ChartSession = { open: 9 * 60, close: 15 * 60 + 30, hours: [9, 11, 13, 15] };

/** 미장 분봉 축: 정규장 09:30~16:00 ET, 센트 단위 가격, 시각 라벨에 KST 병기. 국장은 기본값을 쓴다. */
export function marketChartProps(market: Market, kstOffsetMinutes?: number) {
  if (!isUsZone(market)) return {};
  return {
    session: { open: 9 * 60 + 30, close: 16 * 60, hours: [10, 12, 14, 16] },
    price: (value: number) => value.toFixed(2),
    hourLabel: (h: number) => kstOffsetMinutes === undefined ? `${h}시 ET` : `${h}시 ET (${shiftHm(`${String(h).padStart(2, "0")}:00`, kstOffsetMinutes).slice(0, 2)}시 KST)`,
  };
}

function initialKind(): Kind {
  try {
    return localStorage.getItem(kindStorageKey) === "line" ? "line" : "candle";
  } catch {
    return "candle";
  }
}

// 하루 안의 초를 UTC 시각으로 넘기면 차트가 시장 벽시계 그대로 보여 준다.
const seconds = (time: string) => Number(time.slice(0, 2)) * 3600 + Number(time.slice(3, 5)) * 60 + Number(time.slice(6, 8) || 0);
const minuteOf = (time: string) => (Math.floor(seconds(time) / 60) * 60) as UTCTimestamp;
const hhmm = (time: Time) => {
  const s = time as number;
  return `${String(Math.floor(s / 3600)).padStart(2, "0")}:${String(Math.floor(s / 60) % 60).padStart(2, "0")}`;
};
const css = (name: string) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();

type Axis = { session: ChartSession; price: (value: number) => string; hourLabel?: (hour: number) => string };

export function MinuteChart({ chart, action, session = krSession, money = won, price = number, hourLabel }: {
  chart: ChartView | null;
  action?: ReactNode;
  session?: ChartSession;
  money?: (value: number) => string;
  /** 가격축·가격선 숫자. 미장은 센트 단위가 보여야 한다. */
  price?: (value: number) => string;
  /** 정각 눈금 라벨. 없으면 HH:MM. */
  hourLabel?: (hour: number) => string;
}) {
  const [kind, setKind] = useState(initialKind);
  const [hoverTime, setHoverTime] = useState<number | null>(null);
  const bars = chart?.bars ?? [];
  const title = chart ? (chart.name ? `${chart.name} (${chart.code})` : chart.code) : "오늘";
  const heading = (
    <div className="dashboard-card-heading">
      <h2 className="card-heading">{title} 분봉</h2>
      {chart && <span className="dashboard-caption">마지막 갱신 {chart.updated_at.slice(0, 5)}</span>}
      {action}
    </div>
  );
  if (!chart || bars.length === 0) {
    return (
      <Card className="dashboard-minute">
        {heading}
        <p className="empty-state">오늘 받은 분봉이 없습니다. 엔진이 꺼져 있거나 장 시작 전입니다.</p>
      </Card>
    );
  }

  const last = bars[bars.length - 1].close;
  const vsOpen = (value: number) => (value / bars[0].open - 1) * 100;
  const change = vsOpen(last);
  // 같은 분 봉이 여럿이면 차트가 그린 마지막 봉을 고른다.
  const hover = hoverTime === null ? undefined : [...bars].reverse().find((b) => minuteOf(b.time) === hoverTime);
  // 마우스를 올리면 그 분봉, 아니면 오늘 하루 값. 줄 수가 같아야 차트가 밀리지 않는다.
  const ohlc = hover ?? {
    open: bars[0].open,
    high: Math.max(...bars.map((b) => b.high)),
    low: Math.min(...bars.map((b) => b.low)),
    volume: bars.reduce((sum, b) => sum + b.volume, 0),
  };
  const ohlcLine = (
    <span className="dashboard-caption">
      시 {price(ohlc.open)} · 고 {price(ohlc.high)} ({signedPct(vsOpen(ohlc.high))}) · 저 {price(ohlc.low)} ({signedPct(vsOpen(ohlc.low))}) · 거래량 {number(ohlc.volume)}
    </span>
  );
  const choose = (next: Kind) => {
    setKind(next);
    try { localStorage.setItem(kindStorageKey, next); } catch { /* 저장소가 막혀도 이번 화면은 바뀐다. */ }
  };

  return (
    <Card className="dashboard-minute">
      {heading}
      <div className="minute-summary">
        {hover ? (
          <div>
            {/* 마지막 봉은 아직 만들어지는 중일 수 있어 기본 요약처럼 현재가라 부른다. */}
            <p className="dashboard-caption">{hover.time.slice(0, 5)} {hover === bars[bars.length - 1] ? "현재가" : "종가"}</p>
            <strong className="dashboard-pnl-total">{money(hover.close)}</strong>
            <span className={`dashboard-caption tone-${tone(vsOpen(hover.close))}`}>시가 대비 {signedPct(vsOpen(hover.close))}</span>
            {ohlcLine}
          </div>
        ) : (
          <div>
            <p className="dashboard-caption">현재가</p>
            <strong className="dashboard-pnl-total">{money(last)}</strong>
            <span className={`dashboard-caption tone-${tone(change)}`}>시가 대비 {signedPct(change)}</span>
            {ohlcLine}
          </div>
        )}
        <div className="chart-period" role="group" aria-label="그래프 형태">
          <button type="button" aria-pressed={kind === "candle"} onClick={() => choose("candle")}>캔들</button>
          <button type="button" aria-pressed={kind === "line"} onClick={() => choose("line")}>선</button>
        </div>
      </div>
      <TradingChart chart={chart} kind={kind} axis={{ session, price, hourLabel }} onHover={setHoverTime}
        label={`${title} 오늘 분봉, 현재가 ${money(last)}, 시가 대비 ${signedPct(change)}`} />
    </Card>
  );
}

function TradingChart({ chart, kind, axis, label, onHover }: {
  chart: ChartView; kind: Kind; axis: Axis; label: string; onHover: (time: number | null) => void;
}) {
  const { session, price: priceText, hourLabel } = axis;
  const box = useRef<HTMLDivElement>(null);
  const theme = useThemeVersion();
  const api = useRef<{ chart: IChartApi; volume: ISeriesApi<"Histogram">; fitted: boolean }>(null);
  const price = useRef<{ series: ISeriesApi<"Candlestick" | "Line">; setTrades: ReturnType<typeof createTradeLabels>; lines: IPriceLine[] }>(null);

  const tick = (time: Time) => {
    const s = time as number;
    return hourLabel && s % 3600 === 0 ? hourLabel(s / 3600) : hhmm(time);
  };

  useEffect(() => {
    const c = createChart(box.current!, {
      autoSize: true,
      layout: { background: { color: "transparent" }, textColor: css("--secondary"), fontFamily: "inherit", fontSize: 11 },
      grid: { vertLines: { color: css("--line") }, horzLines: { color: css("--line") } },
      rightPriceScale: { borderColor: css("--line"), scaleMargins: { top: 0.1, bottom: 0.25 } },
      timeScale: { borderColor: css("--line"), timeVisible: true, rightOffset: 0, fixLeftEdge: true, tickMarkFormatter: tick },
      localization: { locale: "ko-KR", priceFormatter: priceText, timeFormatter: hhmm },
    });
    const volume = c.addSeries(HistogramSeries, { priceScaleId: "volume", priceFormat: { type: "volume" }, lastValueVisible: false, priceLineVisible: false });
    c.priceScale("volume").applyOptions({ scaleMargins: { top: 0.8, bottom: 0 } });
    c.subscribeCrosshairMove((p) => onHover(p.point && p.time !== undefined ? p.time as number : null));
    api.current = { chart: c, volume, fitted: false };
    return () => {
      api.current = null;
      price.current = null;
      c.remove();
    };
  }, []);

  const open = chart.bars[0].open;
  // 십자선·기준선 라벨에만 시가 대비 등락률을 붙이고, 축 눈금은 가격만 둬 축이 넓어지지 않게 한다.
  useEffect(() => {
    api.current!.chart.applyOptions({ localization: {
      priceFormatter: (v: number) => `${priceText(v)} ${signedPct((v / open - 1) * 100)}`,
      tickmarksPriceFormatter: (vs: number[]) => vs.map(priceText),
    } });
  }, [priceText, open]);

  // 캔버스는 CSS 변수를 생성 때 한 번 읽으므로 테마가 바뀌면 다시 칠한다.
  useEffect(() => {
    const line = css("--line");
    api.current!.chart.applyOptions({
      layout: { textColor: css("--secondary") },
      grid: { vertLines: { color: line }, horzLines: { color: line } },
      rightPriceScale: { borderColor: line },
      timeScale: { borderColor: line },
    });
  }, [theme]);

  useEffect(() => {
    const c = api.current!.chart;
    // 색은 테마가 바뀔 때 시리즈를 다시 만들지 않도록 아래 데이터 effect에서 칠한다.
    const s = kind === "candle"
      ? c.addSeries(CandlestickSeries, { borderVisible: false })
      : c.addSeries(LineSeries, { lineWidth: 2 });
    price.current = { series: s, setTrades: createTradeLabels(s), lines: [] };
    return () => {
      if (api.current) c.removeSeries(s);
    };
  }, [kind]);

  useEffect(() => {
    const p = price.current;
    if (!api.current || !p) return;
    const [gain, loss, muted] = [css("--gain"), css("--loss"), css("--secondary")];
    // 장 전체 분 칸을 먼저 깔아 갱신마다 가로 위치가 같게 한다. 그래야 확대·스크롤이 유지된다.
    const slots = new Map<number, ChartView["bars"][number] | null>();
    for (let t = session.open * 60; t <= session.close * 60; t += 60) slots.set(t, null);
    for (const b of chart.bars) slots.set(minuteOf(b.time), b);
    const rows = [...slots].sort(([a], [b]) => a - b).map(([t, b]) => ({ time: t as UTCTimestamp, b }));
    p.series.setData(rows.map(({ time, b }) => !b ? { time } : kind === "candle" ? { time, open: b.open, high: b.high, low: b.low, close: b.close } : { time, value: b.close }));
    api.current.volume.setData(rows.map(({ time, b }) => b
      ? { time, value: b.volume, color: `${b.close >= b.open ? gain : loss}73` }
      : { time }));
    if (!api.current.fitted) {
      api.current.chart.timeScale().fitContent();
      api.current.fitted = true;
    }
    const day = chart.bars[chart.bars.length - 1].close - chart.bars[0].open;
    if (kind === "line") p.series.applyOptions({ color: day < 0 ? loss : day > 0 ? gain : muted });
    else p.series.applyOptions({ upColor: gain, downColor: loss, wickUpColor: gain, wickDownColor: loss });
    p.lines.forEach((l) => p.series.removePriceLine(l));
    p.lines = chart.lines.map((l) => p.series.createPriceLine({
      price: l.price, title: l.label, lineStyle: LineStyle.Dashed, lineWidth: 1, axisLabelVisible: true,
      color: l.label === "매수 기준" ? gain : l.label === "매도 기준" ? loss : muted,
    }));
    p.setTrades(chart.fills.map((f) => {
      const buy = f.side === "Buy";
      const time = minuteOf(f.time);
      const bar = [...chart.bars].reverse().find((b) => minuteOf(b.time) <= time) ?? chart.bars[0];
      return {
        time, side: f.side, text: `${buy ? "매수" : "매도"} ${shares(f.qty)}`,
        price: kind === "line" ? bar.close : buy ? bar.low : bar.high,
        background: css(buy ? "--gain-text" : "--primary-text"), color: css("--surface"),
      };
    }));
  }, [chart, kind, session, theme]);

  return <div ref={box} className="minute-canvas" role="img" aria-label={label} />;
}
