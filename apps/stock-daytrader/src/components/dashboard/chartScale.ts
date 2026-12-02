export function tickStep(extent: number) {
  if (extent <= 0) return 1;
  const power = Math.max(1, 10 ** Math.floor(Math.log10(extent)));
  for (const factor of [1, 2, 5, 10]) {
    if (extent <= factor * power) return factor * power;
  }
  return 10 * power;
}

export function tickLabel(value: number) {
  return Math.abs(value) >= 10_000 ? `${value / 10_000}만` : value.toLocaleString("ko-KR");
}
