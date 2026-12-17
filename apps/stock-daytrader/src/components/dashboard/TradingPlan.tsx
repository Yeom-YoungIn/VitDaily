import type { PlanStep, TodayView } from "../../types";
import { Card } from "../common/Card";
import { signedPct } from "../../pages/screenControls";

const strategyLabels = { OpenEntry: "시가 돌파", RangeRevert: "구간 반복", OpeningRangeBreakout: "개장 구간 돌파" };
const stateLabels = { Done: "완료", Running: "진행 중", Stopped: "중지", Pending: "예정" };
export const regimes = { up: "상승", down: "하락", sideways: "횡보" };

function StepRow({ step }: { step: PlanStep }) {
  return (
    <span className={`plan-line plan-${step.state.toLowerCase()}`}>
      <span className="plan-step-icon" aria-hidden="true">
        <svg viewBox="0 0 20 20">
          {step.state === "Done" ? <path d="m4 10 4 4 8-8" /> : step.state === "Running" ? <path d="M10 4v6l4 2" /> : <circle cx="10" cy="10" r="1.5" />}
        </svg>
      </span>
      <span className="plan-step-name">
        <strong>{step.title}</strong>
        <span>{step.kst_time ? `${step.time} ET (${step.kst_time} KST)` : step.time}</span>
      </span>
      <span className="plan-state">{stateLabels[step.state]}</span>
      {step.judgments && <svg className="plan-arrow" viewBox="0 0 20 20" aria-hidden="true"><path d="m5 8 5 5 5-5" /></svg>}
    </span>
  );
}

export function TradingPlan({ steps, today }: { steps: PlanStep[]; today: TodayView | null }) {
  const done = steps.filter(({ state }) => state === "Done").length;
  return (
    <Card className="dashboard-plan">
      <div className="dashboard-card-heading">
        <h2 className="card-heading">오늘의 트레이딩 계획</h2>
        <strong className="plan-progress-count">{done}/{steps.length} 완료</strong>
      </div>
      <progress className="plan-progress" aria-label="오늘 계획 진행률" max={steps.length || 1} value={done} />
      <ol className="plan-steps">
        {steps.map((step) => {
          const panel = step.judgments;
          return (
            <li key={step.key}>
              {panel ? (
                <details>
                  <summary><StepRow step={step} /></summary>
                  <div className="plan-judgments">
                    <p><strong>{panel.decision_label}</strong>{panel.share !== null && ` · 득표율 ${Math.round(panel.share * 100)}%`}</p>
                    {step.key === "judgment" && today?.instrument && <p>
                      {today.instrument.name || today.instrument.code} · {strategyLabels[today.instrument.strategy.kind]}
                    </p>}
                    <ul>
                      {panel.models.map((model) => (
                        <li key={model.model_id}>
                          <p><b>{model.model_id}</b> · {model.regime ? regimes[model.regime] : "판단 없음"}
                            {model.confidence !== null && ` · 확신도 ${Math.round(model.confidence * 100)}%`}
                          </p>
                          {!!model.reasons.length && <ul>{model.reasons.slice(0, 4).map((reason, index) => <li key={index}>{reason}</li>)}</ul>}
                        </li>
                      ))}
                    </ul>
                  </div>
                </details>
              ) : <StepRow step={step} />}
            </li>
          );
        })}
      </ol>
      {today?.budget_note && <p className="plan-runtime-note">{today.budget_note}</p>}
      {today?.afternoon && <p className="plan-runtime-note">{today.afternoon}</p>}
      {today?.unrealized_pct != null && <p className="plan-runtime-note">보유 수익률 {signedPct(today.unrealized_pct)}</p>}
    </Card>
  );
}
