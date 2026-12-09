#!/usr/bin/env bash
# Append the agent's final message and run stats to the step summary, so a run
# that stops early (a question, a refusal, a skipped step) shows why without
# turning on full output in public logs. Only the model's final message is
# printed, never tool output.
#
#   EXECUTION_FILE   claude-code-action's execution_file output
set -euo pipefail
file="${EXECUTION_FILE:-}"
[[ -n "$file" && -s "$file" ]] || exit 0
result="$(jq -s 'flatten | map(select(type == "object" and .type == "result")) | last // {}' "$file")"
{
  printf '## Agent session\n\n'
  jq -r '"Outcome: \(.subtype // "unknown"), turns: \(.num_turns // "?"), cost: $\(.total_cost_usd // "?")"' <<<"$result"
  printf '\n### Final message\n\n'
  jq -r '.result // "(no final message)"' <<<"$result" | head -c 20000
  printf '\n'
} >>"${GITHUB_STEP_SUMMARY:-/dev/stdout}"
