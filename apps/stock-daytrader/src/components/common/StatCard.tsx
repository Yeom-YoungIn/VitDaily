import type { ReactNode } from "react";
import type { Tone } from "./Badge";
import { Card } from "./Card";

interface Props {
  label: ReactNode;
  value: ReactNode;
  detail?: ReactNode;
  tone?: Tone;
  detailTone?: Tone;
  children?: ReactNode;
}

export function StatCard({ label, value, detail, tone = "neutral", detailTone = "muted", children }: Props) {
  return (
    <Card className="stat-card">
      <h2>{label}</h2>
      <div className={`stat-value tone-${tone}`}>{value}</div>
      {detail != null && <p className={`stat-detail tone-${detailTone}`}>{detail}</p>}
      {children}
    </Card>
  );
}
