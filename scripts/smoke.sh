#!/usr/bin/env bash
# Smoke checks for an agent runner, run from the consumer repo's checkout after
# agent-setup. Results go to the step summary; any failure fails the step.
# Delegates harness-specific checks to scripts/harnesses/<AGENT_HARNESS>.sh smoke,
# then runs the shared runner-hardening checks (no root, rootless Docker,
# unreadable Runner.Worker memory, locked runner install).
#
# Environment:
#   AGENT_HARNESS       Active harness (claude, agy, ...)
#   AGENT_MODEL         Resolved model ID/slug
#   AGENT_PROXY_API_KEY Gateway API key
#   MODEL_SKILL         A model-invocable shared skill, e.g. codebase-design
#   MANUAL_SKILL        A disable-model-invocation skill, e.g. wait-what
#   MARKER              Text from MANUAL_SKILL's body that shows it loaded
#   DOCKER_HOST         Rootless Docker socket exported by agent-setup
set -uo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"
# shellcheck source=lib/runner-lock.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/runner-lock.sh"

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
require_env AGENT_HARNESS AGENT_MODEL AGENT_PROXY_API_KEY MODEL_SKILL MANUAL_SKILL MARKER

adapter="$script_dir/harnesses/${AGENT_HARNESS}.sh"
[[ -x "$adapter" ]] || die "unknown harness '$AGENT_HARNESS': missing $adapter"

failed=0
pass() { summary "- PASS: $*"; log "PASS: $*"; }
fail() { summary "- FAIL: $*"; printf '::error::%s\n' "$*" >&2; failed=1; }

summary "## Agent smoke test"
summary ""

# 1. Harness-specific checks (skills, proxy reply, model guard, slash skill).
if ! "$adapter" smoke; then
  failed=1
fi

# 2. Shared runner-hardening checks: no root, rootless Docker, worker memory,
#    locked runner install.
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
elif (exec 3<"/proc/$worker/mem") 2>/dev/null; then
  fail "the runner worker's memory (/proc/$worker/mem) is readable"
else
  pass "the runner worker's memory is not readable"
fi

if ! runner_paths; then
  fail "could not find the Runner.Worker, its install or its externals"
else
  lock_out="$(runner_lock_checks)"
  lock_status=$?
  while read -r result what; do
    if [[ "$result" == ok ]]; then pass "$what"; else fail "$what"; fi
  done <<<"$lock_out"
  if ((lock_status != 0)) && ! grep -q '^bad ' <<<"$lock_out"; then
    fail "the runner install lock checks stopped early (status $lock_status)"
  fi
fi

exit "$failed"
