#!/usr/bin/env bash
# Find ready-for-agent issues that can start now and dispatch implement for
# each, up to LIMIT per run.
#
# With CLOSED set, only the issues that the closed issue was blocking are
# candidates (the unblock path). Without it, every open ready-for-agent issue
# is (the daily sweep). Each candidate must pass the same guards as the
# implement job: no open blockers, not a spec or map, not claimed or waiting,
# no open agent PR, and a trusted ready-for-agent labeler.
#
# Environment:
#   REPO       owner/name
#   CLOSED     number of the issue that was just closed (optional)
#   LIMIT      most dispatches per run (default 3)
#   DRY_RUN=1  list eligible issues without dispatching
#   GH_TOKEN   Agent App token with actions write (dispatch) and issues read
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO
LIMIT="${LIMIT:-3}"
here="$(dirname "${BASH_SOURCE[0]}")"

if [[ -n "${CLOSED:-}" ]]; then
  candidates="$(gh api --paginate "repos/$REPO/issues/$CLOSED/dependencies/blocking?per_page=100" \
    --jq '.[] | select(.state == "open") | .number')"
else
  candidates="$(gh issue list -R "$REPO" --state open --label "$LABEL_READY" --limit 200 \
    --json number --jq 'sort_by(.number) | .[].number')"
fi

dispatched=0
eligible=()
for n in $candidates; do
  ((dispatched < LIMIT)) || break
  verdict="$(GITHUB_OUTPUT='' GITHUB_STEP_SUMMARY='' ACTOR='' "$here/gate.sh" issue implement "$REPO" "$n" 2>/dev/null)" || {
    warn "could not check #$n"
    continue
  }
  if grep -qx 'ok=true' <<<"$verdict"; then
    eligible+=("$n")
    if [[ "${DRY_RUN:-}" != "1" ]]; then
      dispatch "$REPO" implement "$n" unblocked
    fi
    dispatched=$((dispatched + 1))
  else
    log "#$n: $(sed -n 's/^reason=//p' <<<"$verdict")"
  fi
done

out eligible "${eligible[*]:-}"
summary "Eligible issues: ${eligible[*]:-none}$([[ "${DRY_RUN:-}" == "1" ]] && echo ' (dry run)')"
