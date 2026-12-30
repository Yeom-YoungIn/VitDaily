import { StatCard } from "../common/StatCard";
import type { DashboardView } from "../../types";
import { signedPct, tone } from "../../pages/screenControls";
import { Money, useMarket } from "../../market";

function MonthTarget({ target, value }: { target: number; value: number | null }) {
  // 버림: 99.9%를 "100% 달성"으로 보이지 않는다
  const text = value === null ? `목표 ${target}%`
    : value < 0 ? `목표 ${target}%까지 ${(target - value).toFixed(2)}%p`
    : `목표 ${target}% 중 ${Math.floor(value / target * 100)}% 달성`;
  return <>
    <p className="stat-detail tone-muted">{text}</p>
    <progress className="plan-progress stat-progress" aria-label="월 목표 수익률 달성도" aria-valuetext={text}
      max={target} value={Math.min(Math.max(value ?? 0, 0), target)} />
  </>;
}

export function MetricCards({ metrics, running }: { metrics: DashboardView["metrics"]; running: boolean }) {
  const { signedMoney } = useMarket();
  const unavailable = running ? "—" : "엔진 꺼짐";
  return (
    <div className="stat-grid dashboard-stat-grid">
      <StatCard
        label="총 평가 자산"
        value={metrics.total_eval === null ? unavailable : <Money value={metrics.total_eval} />}
        detail={metrics.total_eval_delta === null ? "—" : signedMoney(metrics.total_eval_delta)}
        detailTone={metrics.total_eval_delta === null ? "muted" : tone(metrics.total_eval_delta)}
      />
      <StatCard
        label="이번 달 수익률"
        value={metrics.month_return_pct === null ? "—" : signedPct(metrics.month_return_pct)}
        detail={metrics.month_pnl === null ? "—" : signedMoney(metrics.month_pnl)}
        tone={tone(metrics.month_return_pct ?? 0)}
        detailTone={tone(metrics.month_pnl ?? 0)}
      >
        {metrics.month_target_pct !== null && <MonthTarget target={metrics.month_target_pct} value={metrics.month_return_pct} />}
      </StatCard>
      <StatCard
        label="오늘의 실현 수익"
        value={metrics.today_realized === null ? "—" : <Money value={metrics.today_realized} signed />}
        detail={metrics.today_realized_pct === null ? "—" : signedPct(metrics.today_realized_pct)}
        tone={tone(metrics.today_realized ?? 0)}
        detailTone={tone(metrics.today_realized_pct ?? 0)}
      />
      <StatCard
        label="예수금"
        value={metrics.cash === null ? unavailable : <Money value={metrics.cash} />}
        detail={metrics.cash_ratio === null ? "—" : `현금 비중 ${metrics.cash_ratio.toFixed(1)}%`}
      />
    </div>
  );
}
