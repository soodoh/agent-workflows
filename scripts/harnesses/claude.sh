#!/usr/bin/env bash
# Claude Code harness adapter.
#
# Usage:
#   scripts/harnesses/claude.sh install     # install pinned binary before drop-root
#   scripts/harnesses/claude.sh configure   # managed settings, skills, hooks, env
#   scripts/harnesses/claude.sh run         # execute session, write normalized summary
#   scripts/harnesses/claude.sh smoke       # harness-specific smoke checks
#
# Common environment:
#   AGENT_WORKFLOWS_DIR        Absolute path of agent-workflows checkout
#   CATALOG_FILE               Path to catalog.json
#   AGENT_MODEL                Resolved model ID (e.g. claude-sonnet-5-5)
#   AGENT_EFFORT               Resolved effort (e.g. high)
#   AGENT_AVAILABLE_MODELS     Compact JSON array of allowed models
#   AGENT_PROXY_BASE_URL       Gateway base URL
#   AGENT_PROXY_API_KEY        Gateway API key (only in run/smoke, never exported by configure)
set -euo pipefail
# shellcheck source=../lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/../lib/common.sh"

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="${AGENT_WORKFLOWS_DIR:-$(cd "$script_dir/../.." && pwd)}"
catalog="${CATALOG_FILE:-$root/config/catalog.json}"

cmd_install() {
  local version="${CLAUDE_CODE_VERSION:-$(jq -r '.harnesses.claude.version // empty' "$catalog")}"
  [[ -n "$version" ]] || die "claude version missing from $catalog"

  log "Installing Claude Code CLI $version"
  curl -fsSL https://claude.ai/install.sh | bash -s -- "$version"
  local bin=""
  for candidate in "$HOME/.local/bin/claude" "$(command -v claude 2>/dev/null || true)"; do
    if [[ -n "$candidate" && -x "$candidate" ]]; then
      bin="$(readlink -f -- "$candidate")"
      break
    fi
  done
  [[ -n "$bin" && -x "$bin" ]] || die "claude binary not found after install"
  # Copy to root-owned /usr/local/bin so the session cannot tamper with it after drop-root.sh.
  sudo install -m 0755 -o root -g root "$bin" /usr/local/bin/claude
  # Remove user-writable copy so PATH always resolves /usr/local/bin/claude.
  rm -f "$HOME/.local/bin/claude"
  log "Installed /usr/local/bin/claude ($(/usr/local/bin/claude --version 2>/dev/null | head -n 1))"
}

cmd_configure() {
  local proxy_url="${AGENT_PROXY_BASE_URL:?AGENT_PROXY_BASE_URL is required}"
  local avail="${AGENT_AVAILABLE_MODELS:-}"
  if [[ -z "$avail" ]]; then
    avail="$(jq -c '.routes["claude:anthropic"].available_models // ["claude-opus-5-5","claude-sonnet-5-5"]' "$catalog")"
  fi
  local opus_model sonnet_model
  opus_model="$(jq -r '.routes["claude:anthropic"].tiers.strong | (if type == "array" then .[0] else . end) | .model // "claude-opus-5-5"' "$catalog")"
  sonnet_model="$(jq -r '.routes["claude:anthropic"].tiers.standard | (if type == "array" then .[0] else . end) | .model // "claude-sonnet-5-5"' "$catalog")"

  # Managed settings: lock models, disable background tasks/Workflow/Monitor, set timeouts.
  sudo mkdir -p /etc/claude-code
  jq -n --argjson models "$avail" '{
    availableModels: $models,
    availableModelsMatch: "exact",
    enforceAvailableModels: true,
    attribution: { commit: "", pr: "", sessionUrl: false },
    permissions: { deny: ["Workflow", "Monitor"] },
    env: {
      CLAUDE_CODE_DISABLE_BACKGROUND_TASKS: "1",
      BASH_DEFAULT_TIMEOUT_MS: "600000",
      BASH_MAX_TIMEOUT_MS: "1800000",
      DISABLE_AUTOUPDATER: "1",
      DISABLE_TELEMETRY: "1",
      DISABLE_ERROR_REPORTING: "1"
    }
  }' | sudo tee /etc/claude-code/managed-settings.json >/dev/null

  add_hook() {
    jq --arg cmd "$1" '.hooks.PreToolUse += [{matcher: "Bash", hooks: [{type: "command", command: $cmd}]}]' \
      /etc/claude-code/managed-settings.json | sudo tee /etc/claude-code/managed-settings.json.new >/dev/null
    sudo mv /etc/claude-code/managed-settings.json.new /etc/claude-code/managed-settings.json
  }
  if [[ "${BLOCK_STALE_PUSH:-false}" == "true" ]]; then
    add_hook "$root/scripts/block-stale-push.sh"
  fi
  if [[ "${BLOCK_CLOSED_PR_PUSH:-false}" == "true" ]]; then
    [[ "${PR:-}" =~ ^[0-9]+$ ]] || die "block-closed-pr-push needs PR set to a PR number (got '${PR:-}')"
    add_hook "$root/scripts/block-closed-pr-push.sh $PR"
  fi
  if [[ "${BLOCK_CONFLICT_MARKER_PUSH:-false}" == "true" ]]; then
    add_hook "$root/scripts/block-conflict-marker-push.sh"
  fi
  jq . /etc/claude-code/managed-settings.json >/dev/null

  # Link shared skills into ~/.claude/skills (personal beats project in Claude Code).
  local src="$root/.agents/skills" dest="$HOME/.claude/skills" linked=0 dir name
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

  # Combine shared unattended prompt with Claude harness addendum.
  local prompt_dir="${RUNNER_TEMP:-/tmp}/agent-prompts"
  mkdir -p "$prompt_dir"
  local combined="$prompt_dir/system-claude.md"
  cat "$root/prompts/unattended.md" >"$combined"
  if [[ -f "$root/prompts/harnesses/claude.md" ]]; then
    printf '\n\n' >>"$combined"
    cat "$root/prompts/harnesses/claude.md" >>"$combined"
  fi

  if [[ -n "${GITHUB_ENV:-}" ]]; then
    {
      echo "ANTHROPIC_BASE_URL=${proxy_url%/}"
      echo "ANTHROPIC_DEFAULT_OPUS_MODEL=$opus_model"
      echo "ANTHROPIC_DEFAULT_SONNET_MODEL=$sonnet_model"
      echo "DISABLE_AUTOUPDATER=1"
      echo "AGENT_SYSTEM_PROMPT_FILE=$combined"
    } >>"$GITHUB_ENV"
  fi
  out prompt-file "$combined"
}

cmd_run() {
  require_env AGENT_MODEL AGENT_PROXY_API_KEY PROMPT_FILE
  local model="$AGENT_MODEL"
  local effort="${AGENT_EFFORT:-high}"
  local sys_prompt="${AGENT_SYSTEM_PROMPT_FILE:-$root/prompts/unattended.md}"
  local out_dir="${AGENT_OUTPUT_DIR:-${RUNNER_TEMP:-/tmp}/agent-run}"
  mkdir -p "$out_dir"

  local raw_file="$out_dir/claude-stream.jsonl"
  local summary_json="$out_dir/result.json"
  local structured_file="$out_dir/structured-output.json"
  : >"$raw_file"
  : >"$structured_file"

  local args=(
    -p
    --model "$model"
    --permission-mode bypassPermissions
    --output-format stream-json
    --verbose
    --append-system-prompt-file "$sys_prompt"
  )
  [[ -z "$effort" ]] || args+=(--effort "$effort")
  [[ -z "${MAX_TURNS:-}" ]] || args+=(--max-turns "$MAX_TURNS")

  if [[ "${UNTRUSTED_CHECKOUT:-false}" == "true" ]]; then
    # Ignore project .claude/settings*.json, project hooks, project MCPs and project skills.
    args+=(--setting-sources user --strict-mcp-config)
  fi

  if [[ -n "${ADD_DIRS:-}" ]]; then
    local d
    while IFS= read -r d; do
      [[ -n "$d" ]] || continue
      args+=(--add-dir "$d")
    done <<<"$ADD_DIRS"
  fi

  # Translate harness-agnostic tool policy inputs into --disallowedTools.
  local disallowed=()
  if [[ "${DISALLOW_WRITES:-false}" == "true" ]]; then
    disallowed+=(Edit Write NotebookEdit)
  fi
  if [[ -n "${DISALLOWED_COMMANDS:-}" ]]; then
    local cmd_prefix
    while IFS= read -r cmd_prefix; do
      [[ -n "$cmd_prefix" ]] || continue
      disallowed+=("Bash(${cmd_prefix}:*)")
    done <<<"$DISALLOWED_COMMANDS"
  fi
  if ((${#disallowed[@]} > 0)); then
    args+=(--disallowedTools "${disallowed[@]}")
  fi

  if [[ -n "${JSON_SCHEMA:-}" ]]; then
    args+=(--json-schema "$JSON_SCHEMA")
  fi

  local rc=0
  ANTHROPIC_API_KEY="$AGENT_PROXY_API_KEY" \
    claude "${args[@]}" <"$PROMPT_FILE" >"$raw_file" || rc=$?

  # Extract normalized summary JSON and structured_output from stream-json.
  jq -s \
    --arg harness "claude" \
    --arg provider "${AGENT_PROVIDER:-}" \
    --arg model "$model" \
    --argjson exit_code "$rc" '
    (map(select(type == "object" and .type == "result")) | last // {}) as $r
    | (map(select(type == "object" and .type == "system" and .subtype == "init")) | first // {}) as $init
    | {
        harness: $harness,
        provider: $provider,
        model: $model,
        session_id: ($init.session_id // $r.session_id // ""),
        outcome: ($r.subtype // (if $exit_code == 0 then "success" else "error" end)),
        turns: ($r.num_turns // null),
        cost_usd: ($r.total_cost_usd // null),
        duration_seconds: (if ($r.duration_ms | type) == "number" then (($r.duration_ms / 1000 * 100 | round) / 100) else null end),
        usage: ($r.usage // null),
        permission_denials: ($r.permission_denials // []),
        final_message: ($r.result // ""),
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

  return "$rc"
}

cmd_smoke() {
  require_env AGENT_PROXY_API_KEY ANTHROPIC_BASE_URL AGENT_MODEL MODEL_SKILL MANUAL_SKILL MARKER
  local failed=0
  pass() { summary "- PASS: $*"; log "PASS: $*"; }
  fail() { summary "- FAIL: $*"; printf '::error::%s\n' "$*" >&2; failed=1; }

  summary "Harness: \`claude\` ($(claude --version 2>/dev/null | head -n 1)), model \`$AGENT_MODEL\`, gateway \`$ANTHROPIC_BASE_URL\`"
  summary ""

  local skills="$HOME/.claude/skills" name
  for name in "$MODEL_SKILL" "$MANUAL_SKILL"; do
    if [[ -f "$skills/$name/SKILL.md" ]]; then
      pass "$skills/$name resolves (-> $(readlink "$skills/$name" || echo "a real folder"))"
    else
      fail "$skills/$name/SKILL.md is missing; agent-setup should link it from \$AGENT_WORKFLOWS_DIR/.agents/skills"
    fi
  done
  if grep -q '^disable-model-invocation: true' "$skills/$MANUAL_SKILL/SKILL.md" 2>/dev/null; then
    pass "$MANUAL_SKILL has disable-model-invocation: true"
  else
    fail "$MANUAL_SKILL is not marked disable-model-invocation, so it doesn't test slash-only skills"
  fi

  # Plain reply through the gateway.
  local reply
  reply="$(ANTHROPIC_API_KEY="$AGENT_PROXY_API_KEY" claude -p "Reply with exactly OK and nothing else." --model "$AGENT_MODEL" --max-turns 1 2>&1 | head -c 300)"
  if [[ "$reply" == *OK* ]]; then pass "claude -p replied OK"; else fail "claude -p replied: $reply"; fi

  # Model lock replaces a model outside availableModels.
  local blocked
  blocked="$(ANTHROPIC_API_KEY="$AGENT_PROXY_API_KEY" claude -p "Reply with OK." --model claude-sonnet-5 --max-turns 1 2>&1 | head -c 400)"
  if grep -qi 'restricted' <<<"$blocked"; then
    pass "a model outside availableModels was replaced: $(head -n 1 <<<"$blocked")"
  else
    fail "a model outside availableModels was not restricted; the managed settings are not enforced. Output: $blocked"
  fi

  # Skill checks from an empty directory so only user-level skills count.
  local empty stream stream2 answer session transcript
  empty="$(mktemp -d)"
  stream="$(mktemp)"
  stream2="$(mktemp)"
  (
    cd "$empty"
    ANTHROPIC_API_KEY="$AGENT_PROXY_API_KEY" claude -p "List the names of the skills you can invoke with the Skill tool, one per line, and nothing else." \
      --model "$AGENT_MODEL" --max-turns 1 --output-format stream-json --verbose >"$stream" 2>&1 || true
  )
  if jq -e --arg s "$MODEL_SKILL" 'select(.type == "system" and .subtype == "init") | .skills | index($s)' "$stream" >/dev/null 2>&1; then
    pass "$MODEL_SKILL is in the session's skill list"
  else
    fail "$MODEL_SKILL is not in the session's skill list"
  fi
  answer="$(jq -r 'select(.type == "result") | .result // ""' "$stream" 2>/dev/null)"
  if grep -qF "$MODEL_SKILL" <<<"$answer"; then
    pass "the model sees $MODEL_SKILL"
  else
    fail "the model did not list $MODEL_SKILL"
  fi

  (
    cd "$empty"
    ANTHROPIC_API_KEY="$AGENT_PROXY_API_KEY" claude -p "/$MANUAL_SKILL" --model "$AGENT_MODEL" --max-turns 1 \
      --output-format stream-json --verbose >"$stream2" 2>&1 || true
  )
  session="$(jq -r 'select(.type == "system" and .subtype == "init") | .session_id' "$stream2" 2>/dev/null | head -n 1)"
  transcript="$(find "$HOME/.claude/projects" -name "$session.jsonl" 2>/dev/null | head -n 1)"
  if [[ -n "$session" && -n "$transcript" ]] &&
    grep -qF "<command-name>/$MANUAL_SKILL</command-name>" "$transcript" &&
    grep -qF "$MARKER" "$transcript"; then
    pass "/$MANUAL_SKILL loaded its skill body when invoked by slash command"
  else
    fail "/$MANUAL_SKILL did not load (session ${session:-none}, transcript ${transcript:-missing})"
  fi

  rm -f "$stream" "$stream2"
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
  *) die "usage: claude.sh install|configure|run|smoke" ;;
esac
