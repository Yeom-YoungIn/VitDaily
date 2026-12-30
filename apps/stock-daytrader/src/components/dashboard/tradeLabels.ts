import type { ISeriesApi, ISeriesPrimitive, Time } from "lightweight-charts";

export interface TradeLabel { time: Time; price: number; side: "Buy" | "Sell"; text: string; background: string; color: string }

const height = 24;
const pointer = 7;
const gap = 5;

/** 체결을 배경색 있는 말풍선으로 봉 위(매도)·아래(매수)에 그린다. 기본 마커는 글자 크기와 배경을 바꿀 수 없다. */
export function createTradeLabels(series: ISeriesApi<"Candlestick" | "Line">) {
  let labels: TradeLabel[] = [];
  let requestUpdate = () => {};
  let timeX: (time: Time) => number | null = () => null;
  const primitive: ISeriesPrimitive<Time> = {
    attached: (p) => {
      requestUpdate = p.requestUpdate;
      timeX = (time) => p.chart.timeScale().timeToCoordinate(time);
    },
    paneViews: () => [{
      zOrder: () => "top",
      renderer: () => ({
        draw: (target) => target.useMediaCoordinateSpace(({ context: c, mediaSize }) => {
          const placed: { label: TradeLabel; left: number; right: number; top: number }[] = [];
          c.font = `700 13px ${getComputedStyle(document.body).fontFamily}`;
          c.textAlign = "center";
          c.textBaseline = "middle";
          for (const label of labels) {
            const x = timeX(label.time);
            const y = series.priceToCoordinate(label.price);
            if (x === null || y === null || x < 0 || x > mediaSize.width) continue;
            const width = c.measureText(label.text).width + 16;
            const left = Math.max(2, Math.min(x - width / 2, mediaSize.width - width - 2));
            const down = label.side === "Buy" ? 1 : -1;
            const tip = y + down * gap;
            let top = down > 0 ? tip + pointer : tip - pointer - height;
            // 가까운 체결끼리 겹치면 봉에서 먼 쪽으로 한 칸씩 민다.
            for (let hit; (hit = placed.find((r) => left < r.right + 2 && left + width + 2 > r.left && top < r.top + height + 2 && top + height + 2 > r.top));) {
              top = down > 0 ? hit.top + height + 3 : hit.top - height - 3;
            }
            top = Math.max(2, Math.min(top, mediaSize.height - height - 2));
            placed.push({ label, left, right: left + width, top });

            const base = down > 0 ? top : top + height;
            const baseX = Math.max(left + 10, Math.min(x, left + width - 10));
            c.fillStyle = label.background;
            c.beginPath();
            c.moveTo(x, tip);
            c.lineTo(baseX - 6, base);
            c.lineTo(baseX + 6, base);
            c.closePath();
            c.fill();
          }
          // 밀려난 라벨의 꼬리가 다른 라벨 글자를 덮지 않게 상자는 꼬리를 다 그린 뒤 그린다.
          for (const { label, left, right, top } of placed) {
            c.fillStyle = label.background;
            c.beginPath();
            c.roundRect(left, top, right - left, height, 6);
            c.fill();
            c.fillStyle = label.color;
            c.fillText(label.text, (left + right) / 2, top + height / 2 + 1);
          }
        }),
      }),
    }],
  };
  series.attachPrimitive(primitive);
  return (next: TradeLabel[]) => { labels = next; requestUpdate(); };
}
