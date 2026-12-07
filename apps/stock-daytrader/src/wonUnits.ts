/** 1만 원 이상이면 "123만 4,567원"처럼 억·만 단위로 읽어 준다. 그 미만은 null. */
export function wonUnits(value: number): string | null {
  const won = Math.round(value);
  if (won < 10_000) return null;
  const parts = [[Math.floor(won / 100_000_000), "억"], [Math.floor(won / 10_000) % 10_000, "만"], [won % 10_000, ""]] as const;
  return `${parts.filter(([n]) => n > 0).map(([n, unit]) => `${n.toLocaleString("ko-KR")}${unit}`).join(" ")}원`;
}
