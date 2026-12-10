#!/usr/bin/env bash
# Print the agent's final message and run stats to the job log and the step
# summary (the API can't read summaries), so a run
# that stops early (a question, a refusal, a skipped step) shows why without
# turning on full output in public logs. Printed: the model's final message,
# and, under `### Permission denials`, one line per tool call that was denied
# (the result message's permission_denials): the tool name and the input the
# model wrote for the call (a Bash command, otherwise the input as compact
# JSON), with newlines turned into spaces and cut to 200 characters. Never
# tool output.
#
#   EXECUTION_FILE   claude-code-action's execution_file output
set -euo pipefail
file="${EXECUTION_FILE:-}"
[[ -n "$file" && -s "$file" ]] || exit 0
result="$(jq -s 'flatten | map(select(type == "object" and .type == "result")) | last // {}' "$file")"
# One line per denial; `?` stands in for a missing tool name or input, so a
# malformed entry can't fail the summary.
denials="$(jq -r '.permission_denials | if type == "array" then .[] else empty end
  | if type == "object" then . else {} end
  | "- \(.tool_name // "?" | tostring): \(
      .tool_input as $in
      | if ($in | type) == "object" and ($in.command | type) == "string" then $in.command
        elif $in == null then "?"
        else $in | tojson end
      | gsub("[\r\n]"; " ")
      | if length > 200 then .[0:200] + "..." else . end)"' <<<"$result")"
{
  printf '## Agent session\n\n'
  jq -r '"Outcome: \(.subtype // "unknown"), turns: \(.num_turns // "?"), cost: $\(.total_cost_usd // "?")"' <<<"$result"
  if [[ -n "$denials" ]]; then
    printf '\n### Permission denials\n\n%s\n' "$denials"
  fi
  printf '\n### Final message\n\n'
  jq -r '.result // "(no final message)"' <<<"$result" | head -c 20000
  printf '\n'
} | if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then tee -a "$GITHUB_STEP_SUMMARY"; else cat; fi
