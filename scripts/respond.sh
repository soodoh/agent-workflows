#!/usr/bin/env bash
# The owner replied on an issue or PR labelled agent-waiting: remove the label
# and resume the stage that was waiting, telling it the owner replied (on a
# Renovate PR, hand the reply to the upgrade issue instead).
#
# On an agent PR on an issue branch (escalated by escalate, or one whose
# session asked the owner), the reply also takes the PR back from the owner:
# it removes ready-for-human from the PR and, once fix is dispatched, from the
# issues the PR closes. A ready-for-human whose latest `labeled` event is by
# anyone but the Agent App (the owner added it by hand) stays on the PR and its
# issues; so does one whose labeler can't be read. respond never turns
# auto-merge on: owner-fix-result.sh does that after the fix session has acted
# on the reply (see fix.yml's auto-merge input). The fix run then re-reviews
# the PR if it pushes nothing, unless the PR is held again (agent-waiting or
# ready-for-human); see owner-fix-result.sh.
#
#   agent PR on an issue branch -> fix (reason: owner)
#   agent PR on any other branch -> none: removes agent-waiting only (fix
#                                   would be refused there; the owner handles it)
#   open Renovate PR            -> upgrade-issue (see below)
#   spec issue                  -> to-tickets
#   untriaged issue             -> triage
#   any other issue             -> implement
#
# The label comes off before the dispatch, because the gates refuse a thread
# that is still agent-waiting. If the dispatch fails, the labels it removed go
# back on, the App comments @owner on the thread that the reply was not acted
# on (with the run link), and the script fails, so the owner can reply again.
# If the head branch of an agent PR can't be read, fix is dispatched anyway;
# the fix gate still refuses a non-issue branch.
#
# On an open Renovate PR that agent review escalated (escalate gives it
# agent-waiting), the owner's reply is the decision. With no open upgrade
# issue for the PR (open_issue_for_pr), it files an `Upgrade <dep> to vN`
# issue for implement with the reply quoted under `### Decision`
# (file_upgrade_issue), labelled enhancement and ready-for-agent, so the App's
# label event starts implement. With one open, it appends the reply to that
# issue's body as a new quoted `### Decision` section that wins over earlier
# ones, and changes nothing else on the issue. Either way it then comments the
# issue's link on the PR and removes agent-waiting and ready-for-human from the
# PR. A failed filing or body edit stops the script before the labels come off.
# Nothing is dispatched and nothing is pushed to the Renovate branch.
#
# Environment:
#   REPO, NUMBER, COMMENTER   the thread and who commented
#   COMMENT_ID                the comment that woke this run; its body is the
#                             decision on a Renovate PR; it is refused when
#                             someone but the owner edited it (default: the
#                             owner's latest conversation comment on the PR,
#                             refused the same way, with no fallback to an
#                             older one)
#   DRY_RUN=1                 print the stage without writing (reads the thread
#                             and, on an agent PR, its head branch)
#   GITHUB_SERVER_URL, GITHUB_REPOSITORY, GITHUB_RUN_ID
#                             Actions defaults; the run link in the comment
#                             after a failed dispatch (left out when unset)
#   GH_TOKEN                  Agent App token: issues, actions and
#                             pull_requests write (pull_requests read covers
#                             the head branch and the timeline)
# Output: stage=<fix|none|to-tickets|triage|implement|upgrade-issue>. Exit 0
# when there is nothing to do or the stage completed (a failed link comment, or
# a failed ready-for-human removal from a closing issue, only warns); non-zero
# when COMMENT_ID is not a number, a read or a required write fails, the
# dispatch fails (after putting the labels back), or the owner's comment is
# missing or was edited by someone else.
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
head=""
if [[ "$(jq -r 'has("pull_request")' <<<"$json")" == "true" ]]; then
  author="$(jq -r '.user.login' <<<"$json")"
  if is_agent_bot "$author"; then
    stage=fix
    reason=owner
    # fix only runs on issue branches (gate.sh pr-fix refuses any other head,
    # with only a notice), so a reply there must not dispatch it.
    if head="$(gh api "repos/$REPO/pulls/$NUMBER" --jq '.head.ref')" && [[ -n "$head" ]]; then
      is_issue_branch "$head" || stage=none
    else
      warn "could not read the head branch of PR #$NUMBER; dispatching fix without checking it is an issue branch"
    fi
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

if [[ "$stage" == "none" ]]; then
  gh issue edit "$NUMBER" -R "$REPO" --remove-label "$LABEL_WAITING" >/dev/null
  msg="PR #$NUMBER is on $head, not an issue branch (agent/<issue-number>-<slug>), so no fix agent runs on it: removed $LABEL_WAITING and left the PR to the owner, with its other labels and auto-merge as they were."
  notice "$msg"
  summary "$msg"
  exit 0
fi

if [[ "$stage" == "upgrade-issue" ]]; then
  pr_url="https://github.com/$REPO/pull/$NUMBER"
  existing="$(open_issue_for_pr "$REPO" "$pr_url")" || die "could not list the open issues of $REPO"
  # The comment must be the owner's and not edited by anyone else (the guard
  # owner-comments.sh applies), since its text becomes an implement brief.
  decision="$(owner_comment_body "$REPO" "$NUMBER" "${COMMENT_ID:-}")" ||
    die "could not read the comments on #$NUMBER"
  [[ -n "$decision" ]] || die "no owner comment on #$NUMBER to use as the decision, or someone else edited it"
  body_file="$(mktemp)"
  printf '%s\n' "$decision" >"$body_file"
  # A failed filing or body edit stops the script before the labels come off,
  # so the owner can reply again.
  if [[ -n "$existing" ]]; then
    issue_url="https://github.com/$REPO/issues/$existing"
    new_body="$(mktemp)"
    ok=1
    if old_body="$(gh api "repos/$REPO/issues/$existing" --jq '.body // ""')"; then
      {
        printf '%s\n\n' "$old_body"
        printf 'The owner replied on %s after agent review escalated it again. Their reply, quoted below, is the decision. Where it conflicts with earlier findings or decisions in this issue, it wins.\n\n' "$pr_url"
        printf '### Decision\n\n'
        quote_reply <"$body_file"
      } >"$new_body"
      gh issue edit "$existing" -R "$REPO" --body-file "$new_body" >/dev/null || ok=0
    else
      ok=0
    fi
    rm -f "$body_file" "$new_body"
    ((ok)) || die "could not add the reply to upgrade issue #$existing for $pr_url"
    link="Your reply is added to $issue_url as a decision for the agent implementing the upgrade."
    done_msg="Owner replied on #$NUMBER; added the reply to upgrade issue $issue_url."
  else
    issue_url="$(file_upgrade_issue "$REPO" "$pr_url" "$(jq -r '.title' <<<"$json")" "$body_file" decision)" || issue_url=""
    rm -f "$body_file"
    [[ -n "$issue_url" ]] || die "could not file the upgrade issue for $pr_url"
    link="Your reply is filed as $issue_url for an agent to implement the upgrade."
    done_msg="Owner replied on #$NUMBER; filed upgrade issue $issue_url."
  fi
  # A failed comment must not fail the step: the reply is on the issue, and a
  # re-run would only add it again.
  gh pr comment "$NUMBER" -R "$REPO" \
    --body "$link This PR stays blocked until Renovate closes it." >/dev/null ||
    warn "could not link $issue_url on PR #$NUMBER"
  summary "$done_msg"
  gh issue edit "$NUMBER" -R "$REPO" --remove-label "$LABEL_WAITING,$LABEL_HUMAN" >/dev/null
  exit 0
fi

# restore_after_failed_dispatch LABELS: the dispatch failed after LABELS came
# off the thread. Put them back and tell the owner, so a new reply retries.
# Failures here only warn; the script still fails for the dispatch.
restore_after_failed_dispatch() {
  local restore="$1" body run_url=""
  gh issue edit "$NUMBER" -R "$REPO" --add-label "$restore" >/dev/null ||
    warn "could not put $restore back on #$NUMBER"
  if [[ -n "${GITHUB_SERVER_URL:-}" && -n "${GITHUB_REPOSITORY:-}" && -n "${GITHUB_RUN_ID:-}" ]]; then
    run_url="$GITHUB_SERVER_URL/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID"
  fi
  body="@$AGENT_OWNER Your reply was not acted on: starting \`$stage\` failed${run_url:+ ($run_url)}. Reply again to retry."
  gh issue comment "$NUMBER" -R "$REPO" --body "$body" >/dev/null ||
    warn "could not tell $AGENT_OWNER on #$NUMBER that the dispatch failed"
  die "could not dispatch $stage for #$NUMBER; put $restore back on it"
}

if [[ "$stage" == "fix" ]]; then
  # Take ready-for-human back only when the Agent App added it last (an
  # escalation or a session). One the owner added by hand stays, as it does
  # when the labeler can't be read; owner-fix-result.sh then leaves the PR to
  # the owner after the fix.
  clear_hold=1
  if has_label "$labels" "$LABEL_HUMAN"; then
    if ! labeler="$(latest_labeler "$REPO" "$NUMBER" "$LABEL_HUMAN")"; then
      warn "could not read who added $LABEL_HUMAN to #$NUMBER; keeping it"
      clear_hold=0
    elif ! is_agent_bot "$labeler"; then
      notice "$LABEL_HUMAN on #$NUMBER was added by ${labeler:-an unknown actor}; keeping it"
      clear_hold=0
    fi
  fi
  removed="$LABEL_WAITING"
  restore="$LABEL_WAITING"
  if ((clear_hold)); then
    removed="$LABEL_WAITING,$LABEL_HUMAN"
    if has_label "$labels" "$LABEL_HUMAN"; then restore="$removed"; fi
  fi
  gh issue edit "$NUMBER" -R "$REPO" --remove-label "$removed" >/dev/null
  dispatch "$REPO" fix "$NUMBER" "$reason" || restore_after_failed_dispatch "$restore"
  if ((clear_hold)); then
    while read -r issue; do
      [[ -n "$issue" ]] || continue
      gh issue edit "$issue" -R "$REPO" --remove-label "$LABEL_HUMAN" >/dev/null ||
        warn "could not remove $LABEL_HUMAN from issue #$issue"
    done < <(closing_issues "$REPO" "$NUMBER" || true)
    summary "Owner replied on #$NUMBER; dispatched fix."
  else
    summary "Owner replied on #$NUMBER; dispatched fix and kept the $LABEL_HUMAN hold on the PR and its issues."
  fi
  exit 0
fi

gh issue edit "$NUMBER" -R "$REPO" --remove-label "$LABEL_WAITING" >/dev/null
dispatch "$REPO" "$stage" "$NUMBER" "$reason" || restore_after_failed_dispatch "$LABEL_WAITING"
summary "Owner replied on #$NUMBER; dispatched $stage."
