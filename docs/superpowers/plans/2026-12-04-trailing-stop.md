# 트레일링 스톱 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** OpenEntry 보유분에 트레일링 스톱 익절을 추가한다.

**Architecture:** 최고 종가는 `DaySession`이 보유(`peak: Option<f64>`, 새 보유 때 초기화)하고 `RiskInput.trailing_peak`로 넘긴다. `risk::evaluate`가 손절 다음에 트레일링을 판정한다. 그래프는 `chart_lines`에 익절선을 추가한다.

**Tech Stack:** Rust(Tauri 2), React 19 + TS.

**Spec:** `docs/superpowers/specs/2026-12-04-trailing-stop-design.md`

## Global Constraints
- 값은 `RiskSettings.trailing_start_pct`(기본 2.0)·`trailing_pct`(기본 1.0), serde 기본값으로 기존 settings.json 호환.
- 라벨: `ExitReason::TrailingStop` → "익절(트레일링)", 그래프 `익절선`.
- 커밋은 사용자 지시 시에만.

## Review Focus
- 진입가 근처에서 출렁일 때(시작 전) 트레일링이 걸리지 않는다. (Task 1 테스트)
- RangeRevert·이월 보유분에는 적용되지 않는다. (Task 2 `trailing_peak` None)
- 재계획으로 종목이 바뀌면 최고가가 이어지지 않는다. (Task 2 새 보유 때 초기화)
- 기존 settings.json(필드 없음)이 그대로 읽힌다. (Task 1 config 기본값 테스트)

---

### Task 1: 위험 판정 (risk.rs, config.rs)
**Interfaces — Produces:** `RiskInput { trailing_peak: Option<f64>, .. }`, `ExitReason::TrailingStop`, `RiskSettings { trailing_start_pct: f64, trailing_pct: f64 }`.
- [ ] RED: `trailing_stop_after_start_only` — 진입 10,000, peak 10,150(+1.5%)·종가 9,990 → Ok(손절 전); peak 10,300·종가 10,197 → ExitPosition(TrailingStop); peak 10,300·종가 10,200 → Ok; peak None → Ok.
- [ ] RED: 필드 없는 risk JSON이 2.0/1.0으로 읽힌다.
- [ ] 구현 후 `cargo test --lib` 통과.

### Task 2: 세션·그래프 (session.rs, runtime.rs)
**Consumes:** Task 1. **Produces:** `DaySession::trailing_peak(&self) -> Option<f64>`(OpenEntry 계획 보유분일 때만), `chart_lines(.., trailing: Option<(f64, f64)>)`.
- [ ] RED: 세션 테스트 — OpenEntry 매수 10,000 후 종가 10,300 → 10,190에서 Sell(TrailingStop).
- [ ] RED: `chart_lines`가 시작 뒤 `익절선`(peak × 0.99)을 그린다.
- [ ] 구현 후 `cargo test --lib` 통과.

### Task 3: 설정 화면·타입 (types.ts, SettingsModal.tsx, mocks)
- [ ] `Settings.risk`에 두 필드 추가, `riskFields`에 "트레일링 시작 (%)", "트레일링 되돌림 (%)".
- [ ] `npm run build` 통과.
