#!/usr/bin/env bash
# Antigravity CLI (agy) harness adapter.
#
# Usage:
#   scripts/harnesses/agy.sh install     # install pinned binary before drop-root
#   scripts/harnesses/agy.sh configure   # settings, skills, rules, hooks, env
#   scripts/harnesses/agy.sh run         # execute session, write normalized summary
#   scripts/harnesses/agy.sh smoke       # harness-specific smoke checks
#
# Common environment:
#   AGENT_WORKFLOWS_DIR        Absolute path of agent-workflows checkout
#   CATALOG_FILE               Path to catalog.json
#   AGENT_MODEL                Resolved model slug (e.g. gemini-4-carbon-high)
#   AGENT_EFFORT               Resolved effort (e.g. high)
#   AGENT_PROXY_BASE_URL       Gateway base URL (CLIProxyAPI)
#   AGENT_PROXY_API_KEY        Gateway API key (only in run/smoke, never exported by configure)
set -euo pipefail
# shellcheck source=../lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../lib/common.sh"

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="${AGENT_WORKFLOWS_DIR:-$(cd "$script_dir/../.." && pwd)}"
catalog="${CATALOG_FILE:-$root/config/catalog.json}"

cmd_install() {
  local url sha512 version tmp
  version="$(jq -r '.harnesses.agy.version // empty' "$catalog")"
  url="${AGY_DOWNLOAD_URL:-$(jq -r '.harnesses.agy.linux_x64_url // empty' "$catalog")}"
  sha512="${AGY_SHA512:-$(jq -r '.harnesses.agy.linux_x64_sha512 // empty' "$catalog")}"
  [[ -n "$url" && -n "$sha512" ]] || die "agy linux_x64_url and linux_x64_sha512 must be set in $catalog"

  log "Installing Antigravity CLI (agy) $version"
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' RETURN
  curl -fsSL --retry 2 --max-time 180 -o "$tmp/agy.tar.gz" "$url"
  printf '%s  %s\n' "$sha512" "$tmp/agy.tar.gz" | sha512sum -c -
  tar -xzf "$tmp/agy.tar.gz" -C "$tmp"

  local bin=""
  bin="$(find "$tmp" -type f \( -name agy -o -name 'antigravity*' \) -perm -u+x | head -n 1)"
  if [[ -z "$bin" ]]; then
    # Fallback: single executable in archive.
    bin="$(find "$tmp" -maxdepth 3 -type f -perm -u+x ! -name '*.tar.gz' | head -n 1)"
  fi
  [[ -n "$bin" && -x "$bin" ]] || die "could not locate agy executable in $url"
  sudo install -m 0755 -o root -g root "$bin" /usr/local/bin/agy
  log "Installed /usr/local/bin/agy ($(/usr/local/bin/agy --version 2>/dev/null | head -n 1 || echo "$version"))"
}

cmd_configure() {
  local proxy_url="${AGENT_PROXY_BASE_URL:?AGENT_PROXY_BASE_URL is required}"

  # Base agy settings: Gemini API key mode routed via GOOGLE_GEMINI_BASE_URL to CLIProxyAPI.
  mkdir -p "$HOME/.gemini/antigravity-cli" "$HOME/.gemini/config"
  jq -n '{
    modelProvider: "gemini",
    toolPermission: "always-proceed",
    artifactReviewPolicy: "always-proceed",
    enableTerminalSandbox: false,
    showTips: false,
    showFeedbackSurvey: false,
    notifications: false
  }' >"$HOME/.gemini/antigravity-cli/settings.json"

  # Build global hooks.json (push hooks; stage policy hook is added at run time if needed).
  local hooks_json='{}'
  if [[ "${BLOCK_STALE_PUSH:-false}" == "true" ]]; then
    hooks_json="$(jq --arg cmd "$root/scripts/block-stale-push.sh" '
      .["block-stale-push"] = {
        PreToolUse: [{matcher: "run_command", hooks: [{type: "command", command: $cmd, timeout: 60}]}]
      }' <<<"$hooks_json")"
  fi
  if [[ "${BLOCK_CLOSED_PR_PUSH:-false}" == "true" ]]; then
    [[ "${PR:-}" =~ ^[0-9]+$ ]] || die "block-closed-pr-push needs PR set to a PR number (got '${PR:-}')"
    hooks_json="$(jq --arg cmd "$root/scripts/block-closed-pr-push.sh $PR" '
      .["block-closed-pr-push"] = {
        PreToolUse: [{matcher: "run_command", hooks: [{type: "command", command: $cmd, timeout: 60}]}]
      }' <<<"$hooks_json")"
  fi
  if [[ "${BLOCK_CONFLICT_MARKER_PUSH:-false}" == "true" ]]; then
    hooks_json="$(jq --arg cmd "$root/scripts/block-conflict-marker-push.sh" '
      .["block-conflict-marker-push"] = {
        PreToolUse: [{matcher: "run_command", hooks: [{type: "command", command: $cmd, timeout: 60}]}]
      }' <<<"$hooks_json")"
  fi
  printf '%s\n' "$hooks_json" >"$HOME/.gemini/config/hooks.json"

  # Link shared skills into ~/.gemini/antigravity-cli/skills (highest precedence in agy CLI;
  # overrides workspace .agents/skills on name collisions and cannot be excluded by manifests).
  local src="$root/.agents/skills" dest="$HOME/.gemini/antigravity-cli/skills" linked=0 dir name
  mkdir -p "$dest"
  for dir in "$src"/*/; do
    dir="${dir%/}"
    name="$(basename "$dir")"
    [[ -f "$dir/SKILL.md" ]] || continue
    if [[ -e "$dest/$name" && ! -L "$dest/$name" ]]; then
      warn "$dest/$name already exists and is not a link; left as is."
      continue
    fi
    ln -sfn "$dir" "$dest/$name"
    linked=$((linked + 1))
  done
  ((linked > 0)) || die "Linked no skills from $src into $dest"
  log "Linked $linked skills into $dest"

  # Inject unattended rules + agy addendum as global rule (~/.gemini/AGENTS.md).
  local combined="$HOME/.gemini/AGENTS.md"
  cat "$root/prompts/unattended.md" >"$combined"
  if [[ -f "$root/prompts/harnesses/agy.md" ]]; then
    printf '\n\n' >>"$combined"
    cat "$root/prompts/harnesses/agy.md" >>"$combined"
  fi

  if [[ -n "${GITHUB_ENV:-}" ]]; then
    {
      echo "GOOGLE_GEMINI_BASE_URL=${proxy_url%/}"
      echo "AGY_CLI_DISABLE_AUTO_UPDATE=true"
      echo "AGENT_SYSTEM_PROMPT_FILE=$combined"
    } >>"$GITHUB_ENV"
  fi
  out prompt-file "$combined"
}

# On untrusted review checkouts, neutralize executable harness config files in
# the working tree so agy cannot execute PR-authored hooks, MCP servers, or
# plugins. Git commits remain intact so `git diff` / `git show HEAD:<path>`
# still show every PR change to those paths.
neutralize_untrusted_workspace() {
  local d f
  for d in .agents .agent _agents _agent; do
    [[ -d "$d" ]] || continue
    for f in hooks.json mcp_config.json plugins.json; do
      if [[ -e "$d/$f" ]]; then
        rm -f "$d/$f"
        log "Neutralized untrusted $d/$f in working tree"
      fi
    done
    if [[ -d "$d/plugins" ]]; then
      rm -rf "$d/plugins"
      log "Neutralized untrusted $d/plugins/ in working tree"
    fi
  done
}

cmd_run() {
  require_env AGENT_MODEL AGENT_PROXY_API_KEY PROMPT_FILE
  local model="$AGENT_MODEL"
  local effort="${AGENT_EFFORT:-high}"
  local out_dir="${AGENT_OUTPUT_DIR:-${RUNNER_TEMP:-/tmp}/agent-run}"
  mkdir -p "$out_dir"

  local raw_file="$out_dir/agy-stream.jsonl"
  local summary_json="$out_dir/result.json"
  local structured_file="$out_dir/structured-output.json"
  : >"$raw_file"
  : >"$structured_file"

  if [[ "${UNTRUSTED_CHECKOUT:-false}" == "true" ]]; then
    neutralize_untrusted_workspace
  fi

  # Wire stage tool restrictions into ~/.gemini/config/hooks.json (PreToolUse policy hook)
  # and session --settings permissions.deny.
  local policy_file="$out_dir/agy-policy.json"
  local settings_file="$out_dir/agy-session-settings.json"
  local disallow_writes="${DISALLOW_WRITES:-false}"
  local cmds_json='[]'
  if [[ -n "${DISALLOWED_COMMANDS:-}" ]]; then
    cmds_json="$(jq -R -s 'split("\n") | map(select(length > 0))' <<<"$DISALLOWED_COMMANDS")"
  fi

  if [[ "$disallow_writes" == "true" ]] || [[ "$(jq 'length' <<<"$cmds_json")" -gt 0 ]]; then
    jq -n --argjson dw "$disallow_writes" --argjson cmds "$cmds_json" \
      '{disallow_writes: $dw, disallowed_command_prefixes: $cmds}' >"$policy_file"

    local existing_hooks='{}'
    if [[ -f "$HOME/.gemini/config/hooks.json" ]]; then
      existing_hooks="$(cat "$HOME/.gemini/config/hooks.json")"
    fi
    jq --arg cmd "$root/scripts/agy-policy-hook.sh $policy_file" '
      .["stage-policy"] = {
        PreToolUse: [{matcher: "*", hooks: [{type: "command", command: $cmd, timeout: 15}]}]
      }' <<<"$existing_hooks" >"$HOME/.gemini/config/hooks.json"

    jq -n --argjson dw "$disallow_writes" --argjson cmds "$cmds_json" '{
      modelProvider: "gemini",
      toolPermission: "always-proceed",
      artifactReviewPolicy: "always-proceed",
      enableTerminalSandbox: false,
      permissions: {
        deny: (
          (if $dw then ["write_file(*)"] else [] end)
          + ($cmds | map("command(" + . + ")"))
        )
      }
    }' >"$settings_file"
  else
    jq -n '{
      modelProvider: "gemini",
      toolPermission: "always-proceed",
      artifactReviewPolicy: "always-proceed",
      enableTerminalSandbox: false
    }' >"$settings_file"
  fi

  local prompt_text
  prompt_text="$(cat "$PROMPT_FILE")"

  local args=(
    -p "$prompt_text"
    --model "$model"
    --dangerously-skip-permissions
    --output-format stream-json
    --settings "$settings_file"
  )
  # Only pass --effort when the model slug does not already embed an effort suffix.
  if [[ -n "$effort" && ! "$model" =~ -(low|medium|high|xhigh|max)$ ]]; then
    args+=(--effort "$effort")
  fi
  if [[ -n "${PRINT_TIMEOUT:-}" ]]; then
    args+=(--print-timeout "$PRINT_TIMEOUT")
  fi
  if [[ -n "${ADD_DIRS:-}" ]]; then
    local d
    while IFS= read -r d; do
      [[ -n "$d" ]] || continue
      args+=(--add-dir "$d")
    done <<<"$ADD_DIRS"
  fi
  if [[ -n "${JSON_SCHEMA:-}" ]]; then
    args+=(--json-schema "$JSON_SCHEMA")
  fi

  local rc=0
  GEMINI_API_KEY="$AGENT_PROXY_API_KEY" \
    agy "${args[@]}" >"$raw_file" || rc=$?

  # Normalize agy stream-json into the canonical session summary contract.
  jq -s \
    --arg harness "agy" \
    --arg provider "${AGENT_PROVIDER:-}" \
    --arg model "$model" \
    --argjson exit_code "$rc" '
    (map(select(type == "object" and .event == "result") | .result) | last // {}) as $r
    | (map(select(type == "object" and .event == "step_update" and .step_update.step_type == "tool" and .step_update.state == "DONE"
                  and ((.step_update.tool_info.error.type // "") | ascii_downcase | contains("denied") or contains("permission")))
           | {
               tool_name: (.step_update.tool_name // .step_update.tool_info.name // "?"),
               tool_input: (.step_update.tool_info.parameters // {})
             })) as $denials
    | {
        harness: $harness,
        provider: $provider,
        model: $model,
        session_id: ($r.conversation_id // ""),
        outcome: (if ($r.status // "") == "SUCCESS" then "success"
                  elif ($r.status // "") != "" then ($r.status | ascii_downcase)
                  elif $exit_code == 0 then "success"
                  else "error" end),
        turns: ($r.num_turns // null),
        cost_usd: null,
        duration_seconds: (if ($r.duration_seconds | type) == "number" then (($r.duration_seconds * 100 | round) / 100) else null end),
        usage: ($r.usage // null),
        permission_denials: $denials,
        final_message: ($r.response // $r.error // ""),
        structured_output: ($r.structured_output // null),
        exit_code: $exit_code
      }
  ' "$raw_file" >"$summary_json"

  if jq -e '.structured_output != null' "$summary_json" >/dev/null 2>&1; then
    jq -c '.structured_output' "$summary_json" >"$structured_file"
  fi

  out execution-file "$raw_file"
  out summary-file "$summary_json"
  if [[ -s "$structured_file" ]]; then
    out structured-output "$(cat "$structured_file")"
  else
    out structured-output ""
  fi

  # Also fail if agy exited 0 but reported a non-SUCCESS terminal status.
  if ((rc == 0)); then
    local status_val
    status_val="$(jq -r '.outcome // ""' "$summary_json")"
    if [[ "$status_val" != "success" ]]; then
      rc=1
    fi
  fi
  return "$rc"
}

cmd_smoke() {
  require_env AGENT_PROXY_API_KEY GOOGLE_GEMINI_BASE_URL AGENT_MODEL MODEL_SKILL MANUAL_SKILL MARKER
  local failed=0
  pass() { summary "- PASS: $*"; log "PASS: $*"; }
  fail() { summary "- FAIL: $*"; printf '::error::%s\n' "$*" >&2; failed=1; }

  summary "Harness: \`agy\` ($(agy --version 2>/dev/null | head -n 1 || echo "installed")), model \`$AGENT_MODEL\`, gateway \`$GOOGLE_GEMINI_BASE_URL\`"
  summary ""

  local skills="$HOME/.gemini/antigravity-cli/skills" name
  for name in "$MODEL_SKILL" "$MANUAL_SKILL"; do
    if [[ -f "$skills/$name/SKILL.md" ]]; then
      pass "$skills/$name resolves (-> $(readlink "$skills/$name" || echo "a real folder"))"
    else
      fail "$skills/$name/SKILL.md is missing; agent-setup should link it from \$AGENT_WORKFLOWS_DIR/.agents/skills"
    fi
  done

  # 1. Plain reply through the gateway.
  local out_json reply status_val
  out_json="$(GEMINI_API_KEY="$AGENT_PROXY_API_KEY" agy -p "Reply with exactly OK and nothing else." \
    --model "$AGENT_MODEL" --dangerously-skip-permissions --output-format json --print-timeout 2m 2>&1 || true)"
  status_val="$(jq -r '.status // ""' <<<"$out_json" 2>/dev/null || true)"
  reply="$(jq -r '.response // ""' <<<"$out_json" 2>/dev/null || head -c 300 <<<"$out_json")"
  if [[ "$status_val" == "SUCCESS" && "$reply" == *OK* ]]; then
    pass "agy -p replied OK"
  else
    fail "agy -p failed (status=${status_val:-none}): ${reply:0:300}"
  fi

  # 2. Unknown model fails closed in headless mode.
  local bad_rc=0 bad_out
  bad_out="$(GEMINI_API_KEY="$AGENT_PROXY_API_KEY" agy -p "Reply with OK." \
    --model does-not-exist-model --output-format json 2>&1)" || bad_rc=$?
  if ((bad_rc != 0)) || grep -qi 'not recognized\|invalid model\|ERROR' <<<"$bad_out"; then
    pass "an unknown model failed closed (exit $bad_rc)"
  else
    fail "an unknown model did not fail closed: ${bad_out:0:300}"
  fi

  # 3. Structured output with --json-schema.
  local schema_out
  schema_out="$(GEMINI_API_KEY="$AGENT_PROXY_API_KEY" agy -p "Return verdict pass and summary ok." \
    --model "$AGENT_MODEL" --dangerously-skip-permissions --output-format json --print-timeout 2m \
    --json-schema '{"type":"object","required":["verdict","summary"],"properties":{"verdict":{"type":"string","enum":["pass"]},"summary":{"type":"string"}}}' 2>&1 || true)"
  if jq -e '.status == "SUCCESS" and .structured_output.verdict == "pass"' <<<"$schema_out" >/dev/null 2>&1; then
    pass "agy --json-schema returned valid structured_output"
  else
    fail "agy --json-schema did not return expected structured_output: ${schema_out:0:300}"
  fi

  # 4. User-level skill discovery and slash-command invocation from an empty dir.
  local empty skill_list slash_out
  empty="$(mktemp -d)"
  skill_list="$(cd "$empty" && GEMINI_API_KEY="$AGENT_PROXY_API_KEY" agy -p "List the names of your available skills, one per line, and nothing else." \
    --model "$AGENT_MODEL" --dangerously-skip-permissions --output-format json --print-timeout 2m 2>&1 || true)"
  local skill_list_resp
  skill_list_resp="$(jq -r '.response // ""' <<<"$skill_list" 2>/dev/null || true)"
  if grep -qF "$MODEL_SKILL" <<<"$skill_list_resp"; then
    pass "the model sees $MODEL_SKILL from an empty directory"
  else
    fail "the model did not list $MODEL_SKILL"
  fi

  slash_out="$(cd "$empty" && GEMINI_API_KEY="$AGENT_PROXY_API_KEY" agy -p "/$MANUAL_SKILL" \
    --model "$AGENT_MODEL" --dangerously-skip-permissions --output-format json --print-timeout 2m 2>&1 || true)"
  if jq -e '.status == "SUCCESS" and ((.response // "") | length > 0)' <<<"$slash_out" >/dev/null 2>&1; then
    pass "agy -p /$MANUAL_SKILL completed with a response"
  else
    fail "agy -p /$MANUAL_SKILL failed: ${slash_out:0:300}"
  fi
  rm -rf "$empty"
  return "$failed"
}

action="${1:-}"
shift || true
case "$action" in
  install) cmd_install "$@" ;;
  configure) cmd_configure "$@" ;;
  run) cmd_run "$@" ;;
  smoke) cmd_smoke "$@" ;;
  *) die "usage: agy.sh install|configure|run|smoke" ;;
esac
