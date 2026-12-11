# shellcheck shell=bash
# Shared by the PreToolUse push hooks (scripts/block-*-push.sh). Source this
# file; don't run it.
#
# Speaks both Claude Code and Antigravity CLI (agy) PreToolUse hook protocols:
#   - Claude Code: stdin carries .tool_input.command; blocking prints reason to
#     stderr and exits 2; allowing exits 0 with no output.
#   - agy: stdin carries .toolCall.args.CommandLine (and .cwd); blocking prints
#     {"decision":"deny","reason":"..."} to stdout and exits 0; allowing prints
#     {"decision":"allow"} and exits 0.

HOOK_PROTOCOL="claude"
HOOK_COMMAND=""
HOOK_CWD=""

# hook_init: read the hook payload from stdin once, detect the protocol, extract
# the command and cwd, and cd into HOOK_CWD when set (agy runs hooks in the
# directory containing hooks.json rather than the workspace directory).
hook_init() {
  local payload
  payload="$(cat)"
  if jq -e 'has("toolCall")' <<<"$payload" >/dev/null 2>&1; then
    HOOK_PROTOCOL="agy"
    HOOK_COMMAND="$(jq -r '.toolCall.args.CommandLine // .toolCall.args.command // empty' <<<"$payload")"
    HOOK_CWD="$(jq -r '.cwd // empty' <<<"$payload")"
    if [[ -n "$HOOK_CWD" && -d "$HOOK_CWD" ]]; then
      cd "$HOOK_CWD" || true
    fi
  else
    HOOK_PROTOCOL="claude"
    HOOK_COMMAND="$(jq -r '.tool_input.command // empty' <<<"$payload")"
  fi
}

# hook_command: backwards-compatible wrapper returning the extracted command.
hook_command() {
  if [[ -z "$HOOK_COMMAND" && "$HOOK_PROTOCOL" == "claude" ]]; then
    hook_init
  fi
  printf '%s' "$HOOK_COMMAND"
}

# hook_allow: allow the tool call in the active harness protocol and exit 0.
hook_allow() {
  if [[ "$HOOK_PROTOCOL" == "agy" ]]; then
    printf '{"decision":"allow"}\n'
  fi
  exit 0
}

# hook_deny MESSAGE: block the tool call in the active harness protocol.
hook_deny() {
  local msg="$1"
  if [[ "$HOOK_PROTOCOL" == "agy" ]]; then
    jq -nc --arg reason "$msg" '{decision: "deny", reason: $reason}'
    exit 0
  else
    printf '%s\n' "$msg" >&2
    exit 2
  fi
}

# is_git_push COMMAND: COMMAND runs `git push` where a command starts (the
# start, or after `&&`, `||`, `;`, `|`, `(` or a newline), with options such as
# `-C dir` or `-c k=v` before it. Words inside a commit message or PR body
# don't match.
is_git_push() {
  local nl=$'\n' re
  re="(^|[;&|(${nl}])[[:space:]]*git([[:space:]]+-[^[:space:]]+([[:space:]]+[^-[:space:]][^[:space:]]*)?)*[[:space:]]+push([[:space:];&|)]|\$)"
  [[ "$1" =~ $re ]]
}
