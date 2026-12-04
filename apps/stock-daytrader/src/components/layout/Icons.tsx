import type { Page } from "./navigation";

type Name = Page | "logo" | "settings" | "pause" | "play" | "refresh";

const paths: Record<Name, string> = {
  dashboard: "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z",
  trades: "M3 7h17m-4-4 4 4-4 4M21 17H4m4-4-4 4 4 4",
  holdings: "M3 5h18v14H3zM8 9h8v6H8z",
  accuracy: "M12 3a9 9 0 1 0 9 9M12 7a5 5 0 1 0 5 5M12 11a1 1 0 1 0 1 1M12 12l9-9",
  retro: "M4 4h16v16H4zM8 15v-3m4 3V8m4 7v-5",
  systemLog: "M5 3h14v18H5zM8 7h8M8 12h8M8 17h8",
  logo: "m3 18 7-8 5 4 6-10",
  settings: "M9 5 10 2h4l1 3 2 1 3-.5 2 3.5-2 2v2l2 2-2 3.5-3-.5-2 1-1 3h-4l-1-3-2-1-3 .5L2 15l2-2v-2L2 9l2-3.5 3 .5zM15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0Z",
  pause: "M9 5v14m6-14v14",
  play: "m7 4 13 8-13 8z",
  refresh: "M20 12a8 8 0 1 1-2.3-5.7M20 4v5h-5",
};

export function Icon({ name }: { name: Name }) {
  return <svg viewBox="0 0 24 24" aria-hidden="true"><path d={paths[name]} /></svg>;
}
