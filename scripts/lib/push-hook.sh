# shellcheck shell=bash
# Shared by the PreToolUse push hooks (scripts/block-*-push.sh). Source this
# file; don't run it.

# hook_command: the Bash call's command, from the hook JSON on stdin
# (.tool_input.command), or empty.
hook_command() {
  jq -r '.tool_input.command // empty'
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
