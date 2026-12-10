#!/usr/bin/env bash
# Smoke checks for an agent runner, run from the consumer repo's checkout after
# agent-setup. Results go to the step summary; any failure fails the step.
# The skill checks test the user-level skills agent-setup links into
# ~/.claude/skills, from an empty directory so a project copy can't stand in
# for a missing link.
#
# Environment:
#   ANTHROPIC_API_KEY   proxy key (ANTHROPIC_BASE_URL comes from agent-setup)
#   MODEL_SKILL         a model-invocable shared skill, e.g. codebase-design
#   MANUAL_SKILL        a disable-model-invocation skill, e.g. wait-what
#   MARKER              text from MANUAL_SKILL's body that shows it loaded
#   DOCKER_HOST         rootless Docker socket that agent-setup exports
#                       (rootless-docker.sh); unset fails the Docker checks
set -uo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"
# shellcheck source=lib/runner-lock.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/runner-lock.sh"

require_env ANTHROPIC_API_KEY ANTHROPIC_BASE_URL MODEL_SKILL MANUAL_SKILL MARKER
failed=0
pass() { summary "- PASS: $*"; log "PASS: $*"; }
fail() { summary "- FAIL: $*"; printf '::error::%s\n' "$*" >&2; failed=1; }

summary "## Agent smoke test"
summary ""
summary "Claude Code $(claude --version 2>/dev/null | head -n 1), proxy $ANTHROPIC_BASE_URL"
summary ""

# 1. agent-setup linked the shared skills into the user-level skills directory.
skills="$HOME/.claude/skills"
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

# 2. A plain reply through the proxy.
reply="$(claude -p "Reply with exactly OK and nothing else." --model claude-haiku-5-5 --max-turns 1 2>&1 | head -c 300)"
if [[ "$reply" == *OK* ]]; then pass "claude -p replied OK"; else fail "claude -p replied: $reply"; fi

# 3. The model lock replaces a model outside the list. Claude Code prints
#    'Model "<id>" is restricted by your organization's settings. Using <id> instead.'
blocked="$(claude -p "Reply with OK." --model claude-sonnet-5 --max-turns 1 2>&1 | head -c 400)"
if grep -qi 'restricted' <<<"$blocked"; then
  pass "a model outside availableModels was replaced: $(head -n 1 <<<"$blocked")"
else
  fail "a model outside availableModels was not restricted; the managed settings are not enforced. Output: $blocked"
fi

# 4. The model-invocable skill is listed for the session. Checks 4 and 5 run
#    from an empty directory, so only user-level skills can satisfy them.
empty="$(mktemp -d)"
cd "$empty" || exit 1
stream="$(mktemp)"
claude -p "List the names of the skills you can invoke with the Skill tool, one per line, and nothing else." \
  --model claude-haiku-5-5 --max-turns 1 --output-format stream-json --verbose >"$stream" 2>&1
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

# 5. The slash-only skill runs when invoked as a slash command. The session
#    transcript records the expanded skill body.
stream2="$(mktemp)"
claude -p "/$MANUAL_SKILL" --model claude-haiku-5-5 --max-turns 1 \
  --output-format stream-json --verbose >"$stream2" 2>&1
session="$(jq -r 'select(.type == "system" and .subtype == "init") | .session_id' "$stream2" 2>/dev/null | head -n 1)"
transcript="$(find "$HOME/.claude/projects" -name "$session.jsonl" 2>/dev/null | head -n 1)"
if [[ -n "$session" && -n "$transcript" ]] &&
  grep -qF "<command-name>/$MANUAL_SKILL</command-name>" "$transcript" &&
  grep -qF "$MARKER" "$transcript"; then
  pass "/$MANUAL_SKILL loaded its skill body when invoked by slash command"
else
  fail "/$MANUAL_SKILL did not load (session ${session:-none}, transcript ${transcript:-missing})"
fi

# 6. The session has no root, so it can't read the runner worker's memory,
#    which holds the job's secrets (agent-setup's drop-root.sh). It has
#    rootless Docker instead (rootless-docker.sh): docker run and docker build
#    work, the rootful socket doesn't, and rootlesskit stays the only way into
#    a user namespace (unshare -Ur fails). The worker check below runs after
#    the containers.
if sudo -n true 2>/dev/null; then fail "sudo -n true succeeds"; else pass "sudo -n true fails"; fi
if timeout 20 docker -H "$ROOTFUL_DOCKER_SOCKET" ps >/dev/null 2>&1; then
  fail "docker ps on the rootful socket succeeds"
else
  pass "docker ps on the rootful socket fails"
fi
if unshare -Ur true 2>/dev/null; then fail "unshare -Ur succeeds"; else pass "unshare -Ur fails"; fi
# busybox 1.37.0, pinned by its multi-arch index digest.
image="busybox@sha256:a7dbc319b1438115a207e11930dc4bb3e643dcb3ec0bdd694bb36cd8fad289ec"
if [[ -z "${DOCKER_HOST:-}" ]]; then
  fail "DOCKER_HOST is not set; rootless Docker did not start (see the agent-setup step log)"
else
  if timeout 180 docker run --rm "$image" true >/dev/null 2>&1; then
    pass "docker run works on rootless Docker ($DOCKER_HOST)"
  else
    fail "docker run fails on rootless Docker ($DOCKER_HOST)"
  fi
  if printf 'FROM %s\nRUN true\n' "$image" | timeout 180 docker build -q - >/dev/null 2>&1; then
    pass "docker build works on rootless Docker"
  else
    fail "docker build fails on rootless Docker"
  fi
fi
worker="$(pgrep -f 'Runner.Worker' | head -n 1)"
if [[ -z "$worker" ]]; then
  fail "no Runner.Worker process found"
# Opening mem is the access check (reading offset 0 always fails: it is
# unmapped). What it tests is kernel.yama.ptrace_scope >= 1, which keeps the
# session out of its ancestor's memory; drop-root.sh makes sure of that, and
# root (sudo or the rootful Docker daemon) is what could get around it.
elif (exec 3<"/proc/$worker/mem") 2>/dev/null; then
  fail "the runner worker's memory (/proc/$worker/mem) is readable"
else
  pass "the runner worker's memory is not readable"
fi

# 7. The runner install is locked (drop-root.sh, lib/runner-lock.sh): the
#    session can't write, create or rename anything the worker loads from its
#    install directory or starts from externals, can't read the runner's
#    credential files, and has no setuid-root FUSE helper to mount over them.
if ! runner_paths; then
  fail "could not find the Runner.Worker, its install or its externals"
else
  lock_out="$(runner_lock_checks)"
  lock_status=$?
  while read -r result what; do
    if [[ "$result" == ok ]]; then pass "$what"; else fail "$what"; fi
  done <<<"$lock_out"
  # Checks that stopped early print fewer lines and maybe no bad one.
  if ((lock_status != 0)) && ! grep -q '^bad ' <<<"$lock_out"; then
    fail "the runner install lock checks stopped early (status $lock_status)"
  fi
fi

rm -f "$stream" "$stream2"
cd / && rm -rf "$empty"
exit "$failed"
