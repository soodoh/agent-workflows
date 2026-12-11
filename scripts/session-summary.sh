#!/usr/bin/env bash
# Print the agent's final message and run stats to the job log and the step
# summary (the API can't read summaries), so a run that stops early (a question,
# a refusal, a skipped step) shows why without turning on full output in public
# logs. Printed: the model's final message, and, under `### Permission denials`,
# one line per tool call that was denied: the tool name and the input the model
# wrote for the call (a Bash/run_command command, otherwise the input as compact
# JSON), with newlines turned into spaces and cut to 200 characters. Never tool
# output.
#
# Accepts either:
#   SUMMARY_FILE     Normalized JSON emitted by scripts/harnesses/*.sh
#   EXECUTION_FILE   Legacy Claude Code stream-json / SDK array file
set -euo pipefail

summary_file="${SUMMARY_FILE:-}"
exec_file="${EXECUTION_FILE:-}"

if [[ -n "$summary_file" && -s "$summary_file" ]]; then
  result="$(cat "$summary_file")"
  is_normalized=1
elif [[ -n "$exec_file" && -s "$exec_file" ]]; then
  result="$(jq -s 'flatten | map(select(type == "object" and .type == "result")) | last // {}' "$exec_file")"
  is_normalized=0
else
  exit 0
fi

# One line per denial; `?` stands in for a missing tool name or input, so a
# malformed entry can't fail the summary.
denials="$(jq -r '.permission_denials | if type == "array" then .[] else empty end
  | if type == "object" then . else {} end
  | "- \(.tool_name // "?" | tostring): \(
      .tool_input as $in
      | if ($in | type) == "object" and ($in.command | type) == "string" then $in.command
        elif ($in | type) == "object" and ($in.CommandLine | type) == "string" then $in.CommandLine
        elif $in == null then "?"
        else $in | tojson end
      | gsub("[\r\n]"; " ")
      | if length > 200 then .[0:200] + "..." else . end)"' <<<"$result")"

{
  printf '## Agent session\n\n'
  if ((is_normalized)); then
    jq -r '
      [
        (if (.harness // "") != "" then "Harness: \(.harness)" else empty end),
        (if (.provider // "") != "" then "provider: \(.provider)" else empty end),
        (if (.model // "") != "" then "model: \(.model)" else empty end),
        "Outcome: \(.outcome // "unknown")",
        "turns: \(.turns // "?")",
        (if (.cost_usd | type) == "number" then "cost: $\(.cost_usd)"
         elif (.usage.total_tokens | type) == "number" then "tokens: \(.usage.total_tokens)"
         else "cost: $?" end)
      ] | join(", ")
    ' <<<"$result"
  else
    jq -r '"Outcome: \(.subtype // "unknown"), turns: \(.num_turns // "?"), cost: $\(.total_cost_usd // "?")"' <<<"$result"
  fi
  if [[ -n "$denials" ]]; then
    printf '\n### Permission denials\n\n%s\n' "$denials"
  fi
  printf '\n### Final message\n\n'
  if ((is_normalized)); then
    jq -r 'if (.final_message // "") == "" then "(no final message)" else .final_message end' <<<"$result" | head -c 20000
  else
    jq -r '.result // "(no final message)"' <<<"$result" | head -c 20000
  fi
  printf '\n'
} | if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then tee -a "$GITHUB_STEP_SUMMARY"; else cat; fi
