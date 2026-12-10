#!/usr/bin/env bash
# Is the PR still open? A queued fix run can wait a long time for its slot, and
# the PR may merge or close meanwhile (a merge deletes the branch, so checkout
# would fail). agent-setup runs this before checkout when it is given a PR.
# Prints open=true|false and state=<OPEN|MERGED|CLOSED|unknown>. For a PR that
# is not open it also writes a notice and a step-summary line. If the state
# can't be read it warns and prints open=true, so a failed read never blocks work.
#
# Environment:
#   REPO      owner/name
#   NUMBER    PR number
#   GH_TOKEN  Agent App token: pull_requests read or write
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO NUMBER
if ! state="$(gh pr view "$NUMBER" -R "$REPO" --json state --jq .state)" || [[ -z "$state" ]]; then
  warn "could not read the state of PR #$NUMBER; carrying on as if it were open"
  out open true
  out state unknown
  exit 0
fi

if [[ "$state" == "OPEN" ]]; then
  out open true
else
  notice "PR #$NUMBER is $state; nothing to fix"
  summary "PR #$NUMBER is $state; nothing to fix."
  out open false
fi
out state "$state"
