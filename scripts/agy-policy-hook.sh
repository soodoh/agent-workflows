#!/usr/bin/env bash
# agy PreToolUse policy hook enforcing stage tool restrictions (read-only stages
# and disallowed command prefixes).
#
# Usage: agy-policy-hook.sh <policy-json-file>
#
# Policy JSON schema:
#   {
#     "disallow_writes": true|false,
#     "disallowed_command_prefixes": ["git push", "git commit", ...]
#   }
#
# Reads agy PreToolUse JSON from stdin and emits {"decision":"allow"} or
# {"decision":"deny","reason":"..."} on stdout with exit 0.
set -euo pipefail

policy_file="${1:-}"
payload="$(cat)"

if [[ -z "$policy_file" || ! -r "$policy_file" ]]; then
  printf '{"decision":"allow"}\n'
  exit 0
fi

tool_name="$(jq -r '.toolCall.name // empty' <<<"$payload")"
disallow_writes="$(jq -r '.disallow_writes // false' "$policy_file")"

if [[ "$disallow_writes" == "true" ]]; then
  case "$tool_name" in
    write_file | edit_file | write_to_file | replace_file_content | multi_replace_file_content | notebook_edit)
      jq -nc --arg t "$tool_name" '{decision: "deny", reason: ("Tool " + $t + " is disabled in this read-only stage.")}'
      exit 0
      ;;
  esac
fi

if [[ "$tool_name" == "run_command" ]]; then
  cmd="$(jq -r '.toolCall.args.CommandLine // .toolCall.args.command // empty' <<<"$payload")"
  # Check each segment separated by shell command separators (;, &&, ||, |, (, newline).
  nl=$'\n'
  while IFS= read -r prefix; do
    [[ -n "$prefix" ]] || continue
    # Escape regex metacharacters in the prefix literal.
    esc="$(printf '%s' "$prefix" | sed -E 's/[][\.^$*+?(){}|/\\]/\\&/g')"
    re="(^|[;&|(${nl}])[[:space:]]*${esc}([[:space:];&|)]|\$)"
    if [[ "$cmd" =~ $re ]]; then
      jq -nc --arg p "$prefix" '{decision: "deny", reason: ("Command matching disallowed prefix `" + $p + "` is disabled in this stage.")}'
      exit 0
    fi
  done < <(jq -r '.disallowed_command_prefixes // [] | .[]' "$policy_file")
fi

printf '{"decision":"allow"}\n'
