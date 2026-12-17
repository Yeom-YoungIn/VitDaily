#!/usr/bin/env bash
# 애널리스트·회고를 모델별 Orca 에이전트로 띄우고, 뒤에서 감시하다 끝나면 탭을 닫는다.
# 사용: run-analysts.sh kr|us morning|midday|retro, run-analysts.sh btc|btcus morning|midday  (DRY_RUN=1 이면 명령만 출력, 감시는 하지 않음)
set -euo pipefail

dir=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$dir/../.." && pwd)

close_tab() { orca terminal close --terminal "$1" --tab >/dev/null 2>&1 || true; }

# 띄운 터미널을 돌며 Codex 훅 확인 화면은 "신뢰하지 않고 계속"으로 넘기고, 끝난 에이전트 탭은 닫는다.
# 마지막에 오케스트레이터 자신의 탭(첫 인자)도 닫는다.
supervise() {
  local own=$1; shift
  local pending=("$@") next terms agents pane state h
  local deadline=$(( $(date +%s) + ${ANALYST_TIMEOUT_MIN:-30} * 60 ))
  while [ ${#pending[@]} -gt 0 ] && [ "$(date +%s)" -lt "$deadline" ]; do
    sleep 15
    terms=$(orca terminal list --json 2>/dev/null) || continue
    agents=$(orca agent list --json 2>/dev/null) || continue
    next=()
    for h in "${pending[@]}"; do
      pane=$(jq -r --arg h "$h" '.result.terminals[] | select(.handle == $h) | "\(.tabId):\(.leafId)"' <<<"$terms")
      [ -n "$pane" ] || { echo "$(date +%T) 이미 닫힘: $h"; continue; }
      state=$(jq -r --arg p "$pane" '[.result.agents[] | select(.paneKey == $p) | .state][0] // ""' <<<"$agents")
      if [ "$state" = done ]; then
        close_tab "$h"; echo "$(date +%T) 완료·닫음: $h"; continue
      fi
      if orca terminal read --terminal "$h" --screen 2>/dev/null | grep -q 'Continue without trusting'; then
        orca terminal send --terminal "$h" --text 3 >/dev/null 2>&1 || true
        echo "$(date +%T) 훅 확인 화면 넘김: $h"
      fi
      next+=("$h")
    done
    pending=(${next[@]+"${next[@]}"})
  done
  for h in ${pending[@]+"${pending[@]}"}; do close_tab "$h"; echo "$(date +%T) 시간 초과·닫음: $h"; done
  [ -z "$own" ] || close_tab "$own"
}

if [ "${1:-}" = supervise ]; then shift; supervise "$@"; exit 0; fi

usage="사용: run-analysts.sh kr|us morning|midday|retro 또는 btc|btcus morning|midday"
market=${1:?$usage}
slot=${2:?$usage}
retro_prompt="$repo/docs/stock-daytrader/retro-agent-prompt.md"
market_line="" extra=""

# MODEL_ID  에이전트  모델  추론강도 — 모델 추가·제거는 여기서만 한다. MODEL_ID는 적중률 집계 키라 바꾸지 않는다.
case "$market/$slot" in
  kr/morning)
    prompt_file="$dir/morning-analyst.md"
    models='
Claude-Opus-5.5-High    claude  claude-opus-5-5    high
Claude-Sonnet-5.5-High  claude  claude-sonnet-5-5  high
Codex-Astra-6.3-High    codex   gpt-6.3-astra      high
Codex-Sol-6.2-High      codex   gpt-6.2-sol        high
' ;;
  kr/midday|us/morning|us/midday)
    if [ "$market" = kr ]; then prompt_file="$dir/midday-analyst.md"; else prompt_file="$dir/us-$slot-analyst.md"; fi
    models='
claude-opus-5-5-high    claude  claude-opus-5-5    high
claude-sonnet-5-5-high  claude  claude-sonnet-5-5  high
codex-astra-6.3-high    codex   gpt-6.3-astra      high
codex-sol-6.2-high      codex   gpt-6.2-sol        high
' ;;
  kr/retro|us/retro)
    prompt_file=$retro_prompt
    if [ "$market" = kr ]; then
      extra=" 문서의 MODEL_ID는 위 값으로 바꿔 쓴다."
    else
      market_line=$'\nMARKET: us'
      extra=" 문서의 MODEL_ID와 MARKET은 위 값으로 바꿔 쓴다."
    fi
    models='
claude-opus-5-5-medium  claude  claude-opus-5-5    medium
codex-sol-6.2-high      codex   gpt-6.2-sol        high
' ;;
  # 비트코인(업비트 btc, 토스 ETF btcus)
  btc/morning|btc/midday|btcus/morning|btcus/midday)
    prompt_file="$dir/btc-$slot-analyst.md"
    market_line=$'\nMARKET: '"$market"
    extra=" 문서의 MODEL_ID와 MARKET은 위 값으로 바꿔 쓴다."
    # Astra는 토큰 부족으로 비트코인에서 뺐다(2026-12-17)
    models='
codex-sol-6.2-high      codex   gpt-6.2-sol        high
' ;;
  *) echo "알 수 없는 시장/시간대: $market/$slot ($usage)" >&2; exit 1 ;;
esac
[ -f "$prompt_file" ] || { echo "프롬프트 없음: $prompt_file" >&2; exit 1; }

# 사용량(%)이 이 값 이상인 모델은 띄우지 않는다. 사용량을 읽지 못하면 그대로 띄운다.
usage_limit=${USAGE_LIMIT_PCT:-99}
claude_usage="" codex_usage=""

# Orca 가 새 에이전트에 쓰는 계정의 홈(없으면 빈 값)
account_home() {
  orca account list --agent "$1" --json 2>/dev/null \
    | jq -r '.result as $r | $r.accounts[]? | select(.id == $r.activeAccountId) | .home // empty'
}

# 비공식 경로: Claude Code /usage 와 같은 OAuth 사용량 API. 키체인 항목은 설정 폴더 SHA-256 앞 8자로 구분된다.
fetch_claude_usage() {
  local home service="Claude Code-credentials" token
  home=$(account_home claude)
  [ -z "$home" ] || service="$service-$(printf %s "$home" | shasum -a 256 | cut -c1-8)"
  token=$(security find-generic-password -s "$service" -w 2>/dev/null | jq -r '.claudeAiOauth.accessToken // empty') || return 0
  [ -n "$token" ] || return 0
  curl -sf -m 10 https://api.anthropic.com/api/oauth/usage \
    -H "Authorization: Bearer $token" -H "anthropic-beta: oauth-2025-04-20" || true
}

# codex app-server 의 account/rateLimits/read. 계정 홈은 Orca 가 고른 Codex 계정을 쓴다.
fetch_codex_usage() {
  local home
  home="$HOME/Library/Application Support/orca/codex-accounts/$(orca account list --agent codex --json 2>/dev/null | jq -r '.result.activeAccountId // empty')/home"
  [ -d "$home" ] || home=${CODEX_HOME:-$HOME/.codex}
  { printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"run-analysts","version":"0"}}}' \
      '{"jsonrpc":"2.0","method":"initialized"}' '{"jsonrpc":"2.0","id":2,"method":"account/rateLimits/read"}'; sleep 10; } \
    | CODEX_HOME=$home codex app-server 2>/dev/null | grep -m1 '"id":2' | jq -c '.result.rateLimits // empty' || true
}

# 모델의 가장 높은 사용량(정수 %). 모르면 빈 값. 사용량은 루프에서 미리 받아 둔다.
used_pct() {
  local agent=$1 model=$2
  case $agent in
    claude)
      jq -r --arg k "seven_day_$(sed -E 's/^claude-([a-z]+).*/\1/' <<<"$model")" \
        '[.five_hour.utilization, .seven_day.utilization, .[$k].utilization?] | map(select(. != null)) | max // empty | floor' <<<"$claude_usage" 2>/dev/null ;;
    codex)
      jq -r '[.primary.usedPercent, .secondary.usedPercent] | map(select(. != null)) | max // empty | floor' <<<"$codex_usage" 2>/dev/null ;;
  esac
}

failed=() handles=() skipped=()
while read -r id agent model effort; do
  [ -n "$id" ] || continue
  case $agent in
    claude) [ -n "$claude_usage" ] || claude_usage=$(fetch_claude_usage </dev/null) ;;
    codex) [ -n "$codex_usage" ] || codex_usage=$(fetch_codex_usage </dev/null) ;;
  esac
  pct=$(used_pct "$agent" "$model" || true)
  if [ -z "$pct" ]; then
    echo "사용량 확인 실패: $id — 그대로 실행" >&2
  elif [ "$pct" -ge "$usage_limit" ]; then
    echo "건너뜀: $id (사용량 ${pct}% ≥ ${usage_limit}%)" >&2
    skipped+=("$id")
    continue
  fi
  prompt="MODEL_ID: $id$market_line

$prompt_file 를 처음부터 끝까지 읽고 그 지시를 그대로 따른다.$extra"
  cmd=(orca agent launch --agent "$agent" --model "$model" --effort "$effort"
       --surface terminal --worktree "path:$repo" --prompt "$prompt" --json)
  if [ -n "${DRY_RUN:-}" ]; then printf '%s\n' "$prompt" "---"; echo "실행: $id"; continue; fi
  if out=$("${cmd[@]}"); then
    echo "실행: $id"
    h=$(jq -r '.result.outcome.handle // empty' <<<"$out")
    [ -z "$h" ] || handles+=("$h")
  else
    echo "실패: $id" >&2
    failed+=("$id")
  fi
done <<<"$models"

if [ -z "${DRY_RUN:-}" ]; then
  log="${TMPDIR:-/tmp}/run-analysts-$market-$slot.log"
  # 오케스트레이터 턴이 끝난 뒤에도 돌도록 분리해서 띄운다
  nohup "$0" supervise "${ORCA_TERMINAL_HANDLE:-}" ${handles[@]+"${handles[@]}"} >"$log" 2>&1 </dev/null &
  echo "감시 시작: 에이전트 ${#handles[@]}개, 로그 $log"
fi

[ ${#skipped[@]} -eq 0 ] || echo "사용량 한도로 건너뛴 모델: ${skipped[*]}" >&2
[ ${#failed[@]} -eq 0 ] || { echo "실행 실패 모델: ${failed[*]}" >&2; exit 1; }
