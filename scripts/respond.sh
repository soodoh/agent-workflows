#!/usr/bin/env bash
# The owner replied on an issue or PR labelled agent-waiting: remove the label
# and re-run the stage that was waiting, telling it the owner replied.
#
# On an agent PR (escalated by escalate, or one whose session asked the
# owner), the reply also takes the PR back from the owner: it removes
# ready-for-human from the PR and from the issues it closes, and turns
# auto-merge back on when AUTO_MERGE is true. The fix run then re-reviews the
# PR if it pushes nothing, unless the session asked the owner again
# (agent-waiting); see owner-fix-result.sh.
#
#   agent PR                    -> fix (reason: owner)
#   spec issue                  -> to-tickets
#   untriaged issue             -> triage
#   any other issue             -> implement
#
# Environment:
#   REPO, NUMBER, COMMENTER   the thread and who commented
#   AUTO_MERGE=true           turn auto-merge back on for an agent PR (default off)
#   DRY_RUN=1                 print the stage without writing
#   GH_TOKEN                  Agent App token: issues, actions, pull_requests and
#                             contents write (contents for the auto-merge toggle)
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO NUMBER COMMENTER
is_owner "$COMMENTER" || { notice "comment by $COMMENTER, not $AGENT_OWNER"; exit 0; }

json="$(gh api "repos/$REPO/issues/$NUMBER")"
labels="$(jq -r '.labels[].name' <<<"$json")"
has_label "$labels" "$LABEL_WAITING" || { notice "#$NUMBER is not '$LABEL_WAITING'"; exit 0; }

stage=""
reason="owner-replied"
if [[ "$(jq -r 'has("pull_request")' <<<"$json")" == "true" ]]; then
  author="$(jq -r '.user.login' <<<"$json")"
  is_agent_bot "$author" || { notice "PR #$NUMBER is by $author; nothing to resume"; exit 0; }
  stage=fix
  reason=owner
elif is_spec "$(jq -r '.body // ""' <<<"$json")"; then
  stage=to-tickets
elif has_label "$labels" "$LABEL_TRIAGE" ||
  ! grep -qxE 'needs-info|ready-for-agent|ready-for-human|wontfix' <<<"$labels"; then
  stage=triage
else
  stage=implement
fi

out stage "$stage"
if [[ "${DRY_RUN:-}" == "1" ]]; then exit 0; fi

if [[ "$stage" == "fix" ]]; then
  gh issue edit "$NUMBER" -R "$REPO" --remove-label "$LABEL_WAITING,$LABEL_HUMAN" >/dev/null
  while read -r issue; do
    [[ -n "$issue" ]] || continue
    gh issue edit "$issue" -R "$REPO" --remove-label "$LABEL_HUMAN" >/dev/null ||
      warn "could not remove $LABEL_HUMAN from issue #$issue"
  done < <(closing_issues "$REPO" "$NUMBER" || true)
  if [[ "${AUTO_MERGE:-}" == "true" ]]; then
    gh pr merge "$NUMBER" -R "$REPO" --auto --squash ||
      warn "could not turn auto-merge back on for #$NUMBER"
  fi
else
  gh issue edit "$NUMBER" -R "$REPO" --remove-label "$LABEL_WAITING" >/dev/null
fi
dispatch "$REPO" "$stage" "$NUMBER" "$reason"
summary "Owner replied on #$NUMBER; dispatched $stage."
