const dateFormat = new Intl.DateTimeFormat("sv-SE", { timeZone: "Asia/Seoul" });
const timeFormat = new Intl.DateTimeFormat("ko-KR", {
  timeZone: "Asia/Seoul", hour: "2-digit", minute: "2-digit", hourCycle: "h23",
});

export function kstDate(now = new Date()): string {
  return dateFormat.format(now);
}

export function kstTime(now = new Date()): string {
  return timeFormat.format(now);
}

export function shiftDate(date: string, days: number): string {
  const next = new Date(`${date}T00:00:00Z`);
  next.setUTCDate(next.getUTCDate() + days);
  return next.toISOString().slice(0, 10);
}

const zones = { Kr: "Asia/Seoul", Us: "America/New_York", Btc: "Asia/Seoul", BtcUs: "America/New_York" } as const;

/** 시장 현지 날짜(미장·비트코인 ETF는 미국 동부). 거래일·일지 날짜 기준이다. */
export function marketDate(market: keyof typeof zones, now = new Date()): string {
  return new Intl.DateTimeFormat("sv-SE", { timeZone: zones[market] }).format(now);
}

export function marketTime(market: keyof typeof zones, now = new Date()): string {
  return new Intl.DateTimeFormat("ko-KR", { timeZone: zones[market], hour: "2-digit", minute: "2-digit", hourCycle: "h23" }).format(now);
}

/** "HH:MM" 현지 시각에 분을 더한 한국 시각 */
export function shiftHm(hm: string, minutes: number): string {
  const total = ((Number(hm.slice(0, 2)) * 60 + Number(hm.slice(3, 5)) + minutes) % 1440 + 1440) % 1440;
  return `${String(Math.floor(total / 60)).padStart(2, "0")}:${String(total % 60).padStart(2, "0")}`;
}
