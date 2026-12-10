#!/usr/bin/env bash
# The owner replied on an issue or PR labelled agent-waiting: remove the label
# and resume the stage that was waiting (on a Renovate PR, file an upgrade
# issue instead), telling it the owner replied.
#
# On an agent PR (escalated by escalate, or one whose session asked the
# owner), the reply also takes the PR back from the owner: it removes
# ready-for-human from the PR and from the issues it closes, and turns
# auto-merge back on when AUTO_MERGE is true. The fix run then re-reviews the
# PR if it pushes nothing, unless the session asked the owner again
# (agent-waiting); see owner-fix-result.sh.
#
#   agent PR                    -> fix (reason: owner)
#   open Renovate PR            -> upgrade-issue (see below)
#   spec issue                  -> to-tickets
#   untriaged issue             -> triage
#   any other issue             -> implement
#
# On an open Renovate PR that agent review escalated (escalate gives it
# agent-waiting), the reply files an `Upgrade <dep> to vN` issue for implement
# with the reply quoted under `### Decision` (file_upgrade_issue), labelled
# enhancement and ready-for-agent, so the App's label event starts implement.
# It files nothing when an open issue already contains the PR's URL, comments
# the link on the PR only when it filed one, then removes agent-waiting and
# ready-for-human from the PR. Nothing is dispatched and nothing is pushed to
# the Renovate branch.
#
# Environment:
#   REPO, NUMBER, COMMENTER   the thread and who commented
#   COMMENT_ID                the comment that woke this run; its body is the
#                             decision on a Renovate PR; it is refused when
#                             someone but the owner edited it (default: the
#                             owner's latest conversation comment on the PR,
#                             refused the same way, with no fallback to an
#                             older one)
#   AUTO_MERGE=true           turn auto-merge back on for an agent PR (default off)
#   DRY_RUN=1                 print the stage without writing
#   GH_TOKEN                  Agent App token: issues, actions, pull_requests and
#                             contents write (contents for the auto-merge toggle)
# Output: stage=<fix|to-tickets|triage|implement|upgrade-issue>. Exit 0 when
# there is nothing to do or the stage completed (a failed link comment only
# warns); non-zero when COMMENT_ID is not a number, a read or a required write
# fails, or the owner's comment is missing or was edited by someone else.
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO NUMBER COMMENTER
if [[ -n "${COMMENT_ID:-}" ]]; then
  [[ "$COMMENT_ID" =~ ^[0-9]+$ ]] || die "COMMENT_ID is not a number: $COMMENT_ID"
fi
is_owner "$COMMENTER" || { notice "comment by $COMMENTER, not $AGENT_OWNER"; exit 0; }

json="$(gh api "repos/$REPO/issues/$NUMBER")"
labels="$(jq -r '.labels[].name' <<<"$json")"
has_label "$labels" "$LABEL_WAITING" || { notice "#$NUMBER is not '$LABEL_WAITING'"; exit 0; }

stage=""
reason="owner-replied"
if [[ "$(jq -r 'has("pull_request")' <<<"$json")" == "true" ]]; then
  author="$(jq -r '.user.login' <<<"$json")"
  if is_agent_bot "$author"; then
    stage=fix
    reason=owner
  elif is_renovate "$author"; then
    [[ "$(jq -r '.state' <<<"$json")" == "open" ]] || { notice "Renovate PR #$NUMBER is not open"; exit 0; }
    stage=upgrade-issue
  else
    notice "PR #$NUMBER is by $author; nothing to resume"
    exit 0
  fi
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

if [[ "$stage" == "upgrade-issue" ]]; then
  pr_url="https://github.com/$REPO/pull/$NUMBER"
  existing="$(open_issue_for_pr "$REPO" "$pr_url")"
  if [[ -n "$existing" ]]; then
    summary "Upgrade issue #$existing already open for $pr_url; filed nothing."
  else
    # The comment must be the owner's and not edited by anyone else (the guard
    # owner-comments.sh applies), since its text becomes an implement brief.
    decision="$(owner_comment_body "$REPO" "$NUMBER" "${COMMENT_ID:-}")" ||
      die "could not read the comments on #$NUMBER"
    [[ -n "$decision" ]] || die "no owner comment on #$NUMBER to use as the decision, or someone else edited it"
    body_file="$(mktemp)"
    printf '%s\n' "$decision" >"$body_file"
    # A failed filing stops the script before the labels come off, so the owner
    # can reply again.
    issue_url="$(file_upgrade_issue "$REPO" "$pr_url" "$(jq -r '.title' <<<"$json")" "$body_file" decision)" || issue_url=""
    rm -f "$body_file"
    [[ -n "$issue_url" ]] || die "could not file the upgrade issue for $pr_url"
    # A failed comment must not fail the step: the issue exists, so a re-run files nothing more.
    gh pr comment "$NUMBER" -R "$REPO" \
      --body "Your reply is filed as $issue_url for an agent to implement the upgrade. This PR stays blocked until Renovate closes it." >/dev/null ||
      warn "could not link $issue_url on PR #$NUMBER"
    summary "Owner replied on #$NUMBER; filed upgrade issue $issue_url."
  fi
  gh issue edit "$NUMBER" -R "$REPO" --remove-label "$LABEL_WAITING,$LABEL_HUMAN" >/dev/null
  exit 0
fi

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
