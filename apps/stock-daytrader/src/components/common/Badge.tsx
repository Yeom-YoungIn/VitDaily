import type { ReactNode } from "react";

export type Tone = "neutral" | "muted" | "primary" | "gain" | "loss" | "success" | "warning";

export function Badge({ children, tone = "neutral" }: { children: ReactNode; tone?: Tone }) {
  return <span className={`badge tone-${tone}`}>{children}</span>;
}
