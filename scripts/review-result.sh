#!/usr/bin/env bash
# Publish a review verdict: a PR comment, the agent-review check run on the
# head SHA, then the next step (dispatch fix, hand the PR to the owner, or file
# an upgrade issue for a Renovate PR). A PR labelled ready-for-human or
# agent-waiting gets the comment and check run, but no fix, no label and no
# @-mention (a Renovate upgrade issue is still filed). A verdict that would
# escalate on any other PR (human; changes on a non-agent PR, on an agent PR
# whose head isn't an issue branch, or at MAX_ROUNDS) still turns auto-merge
# off there, so a passing review can't merge a PR the owner hasn't answered. A
# passing review on a held PR publishes `success` too, but turns auto-merge off
# first (before the check run).
# fix only runs on issue branches (agent/<issue-number>-<slug>), so a changes
# verdict below MAX_ROUNDS on an agent PR on any other branch (for example
# skills-sync or agent/skills-sync) goes to the owner instead of dispatching a
# fix the gate would refuse. The script reads the head branch itself; if that
# fails it warns and dispatches fix anyway; the gate still guards it.
# On an agent PR's terminal review it also files the review's follow_ups as
# needs-triage issues, before the check run, held or not.
# A Renovate PR with an open upgrade issue (open_issue_for_pr) is waiting on
# that issue: any verdict but error publishes a failing check titled `Waiting
# on upgrade issue #N` (comment heading too), turns auto-merge off and does
# nothing else (no second issue, no label, no escalation), so a Renovate push
# can't merge the bare bump while implement works the issue. If the issue
# lookup fails, the script fails before the check run. A final pass on a
# Renovate PR clears a stale escalation: it removes agent-waiting, and
# ready-for-human, when the Agent App added that label last (latest_labeler),
# so a later owner comment doesn't file an upgrade issue the PR no longer
# needs. A failed read or removal only warns.
#
# Environment:
#   REPO, PR, HEAD_SHA   the pull request and the commit that was reviewed
#   KIND                 agent | renovate (who wrote the PR); renovate also reads the
#                        repo's open issues, for the PR's upgrade issue
#   VERDICT              pass | changes | human | error
#   SUMMARY              one or two sentences for the check run
#   BODY_FILE            markdown findings to post as the PR comment, and as the
#                        upgrade issue body for a Renovate `changes` verdict, less a
#                        final `## Not part of this upgrade` section, which stays only
#                        in the comment (see file_upgrade_issue) (optional)
#   MAX_ROUNDS           "changes" rounds before escalating (default 2); only rounds
#                        since the owner's latest PR comment count (review_failures)
#   PROTECTED_PATHS      whitespace-separated path prefixes that always need the owner
#                        (default ".github/"; empty turns the check off)
#   RENOVATE_USES_EXEMPT true | false (default false; review.yml always sets it from
#                        its input, which defaults to true). When true, a passing
#                        Renovate PR whose only changes under PROTECTED_PATHS are
#                        `uses:` ref bumps skips the protected-paths override
#   FOLLOW_UPS_FILE      JSON array of {title, body}: pre-existing bugs and deferred
#                        work from the review (optional; empty or unset files nothing).
#                        Agent PRs only: each becomes a needs-triage issue, linked
#                        from the review comment. Filed only on a terminal review:
#                        pass, human, changes at MAX_ROUNDS, or changes on a head
#                        that isn't an issue branch (a changes round below the limit
#                        on an issue branch files nothing, whether it dispatches fix
#                        or the PR is held).
#                        See lib/follow-ups.sh.
#   GH_TOKEN             Agent App token: pull_requests, issues, checks and actions write
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"
# shellcheck source=lib/follow-ups.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/follow-ups.sh"

require_env REPO PR HEAD_SHA KIND VERDICT
MAX_ROUNDS="${MAX_ROUNDS:-2}"
SUMMARY="${SUMMARY:-}"
PROTECTED_PATHS="${PROTECTED_PATHS-.github/}"
# Split on any whitespace (spaces, tabs, newlines), e.g. a YAML `|` block.
set -f
# shellcheck disable=SC2206
prefixes=($PROTECTED_PATHS)
set +f

# True when every changed file under a protected prefix is a modified file that
# only bumps `uses:` refs, as in a Renovate action bump. In each such file every
# removed `uses:` line pairs, in order within the same run of consecutive changed
# lines (context lines and `@@` headers end a run), with an added `uses:` line for
# the same `owner/repo[/path]` (same indentation and key or list-item form); only
# the `@ref` and a trailing `# ...` comment may differ. Any other changed line, an
# added, removed or moved step, or a swapped action is not a bump. The diff decides, not
# the model. Fails closed: a protected file with no patch (binary, too large, pure
# rename), a rename, a `uses:` value with no `@ref`, or any error reading the
# files returns false.
renovate_uses_only() {
  local pages
  pages="$(gh api --paginate "repos/$REPO/pulls/$PR/files?per_page=100" --jq '.[]' | jq -s '.')" || return 1
  # The prefixes come from the same array the bash loop uses, so both sides
  # agree on the tokens whatever whitespace separates them.
  jq -e '
    $ARGS.positional as $p
    | "^(?<sign>[+-])(?<head>\\s*(?:-\\s+)?uses:\\s+[^\\s#@]+)@[^\\s#]+(?:\\s+#.*)?$" as $uses
    | def runs:
        reduce (.patch | split("\n"))[] as $l ({runs: [], open: false};
          if ($l | test("^[+-]")) then
            (if .open then .runs[-1] += [$l] else .runs += [[$l]] | .open = true end)
          else .open = false end)
        | .runs;
      def bump:
        all(runs[]; all(.[]; test($uses))
          and (map(capture($uses)) as $c
               | ($c | map(select(.sign == "-") | .head)) == ($c | map(select(.sign == "+") | .head))));
      [.[] | select(.filename as $f | any($p[]; . as $x | $f | startswith($x)))] as $protected
    | ($protected | length) > 0
      and all($protected[]; .status == "modified" and ((.patch // "") | length) > 0 and bump)
  ' --args "${prefixes[@]}" <<<"$pages" >/dev/null
}

# A passing review can't merge changes to protected paths: the ruleset's
# code-owner rule doesn't reliably hold them with 0 required approvals, so the
# check fails and the owner merges after reading the change. The one exception
# is a Renovate PR that only bumps `uses:` refs (see renovate_uses_only).
# The override's human verdict is the owner's to merge, not to answer, so it
# doesn't take the Renovate reply path (agent-waiting, an upgrade issue).
protected_override=false
if [[ "$VERDICT" == "pass" && -n "$PROTECTED_PATHS" ]]; then
  files="$(gh api --paginate "repos/$REPO/pulls/$PR/files?per_page=100" --jq '.[].filename')"
  hit="" hit_prefix=""
  for prefix in "${prefixes[@]}"; do
    while IFS= read -r file; do
      if [[ "$file" == "$prefix"* ]]; then hit="$file" hit_prefix="$prefix" && break 2; fi
    done <<<"$files"
  done
  if [[ -n "$hit" ]]; then
    if [[ "$KIND" == "renovate" && "${RENOVATE_USES_EXEMPT:-false}" == "true" ]] && renovate_uses_only; then
      SUMMARY="Renovate changes only \`uses:\` refs under ${prefixes[*]}. Review: ${SUMMARY:-passed}"
    else
      VERDICT=human protected_override=true
      SUMMARY="Changes $hit_prefix (e.g. $hit), which needs the owner. Review: ${SUMMARY:-passed}"
    fi
  fi
fi

case "$VERDICT" in
  pass) conclusion=success title="Approved by agent review" ;;
  changes) conclusion=failure title="$REVIEW_CHANGES_TITLE" ;;
  human) conclusion=failure title="Needs a human decision" ;;
  # cancelled blocks the merge like failure but isn't counted as a review round.
  error) conclusion=cancelled title="Agent review did not finish" ;;
  *) die "unknown verdict: $VERDICT" ;;
esac
[[ -n "$SUMMARY" ]] || SUMMARY="$title."

# A Renovate PR whose upgrade issue is open is waiting on it: implement bumps
# the dependency together with the migration on an agent branch, and Renovate
# then closes this PR. Whatever this review says (a pass that reads the owner's
# reply as settled, say), the bare bump must not merge meanwhile, so the check
# fails and names the issue. A failed lookup stops the script before any check
# run is posted; the missing required check blocks the merge too.
upgrade_issue=""
if [[ "$KIND" == "renovate" && "$VERDICT" != "error" ]]; then
  upgrade_issue="$(open_issue_for_pr "$REPO" "https://github.com/$REPO/pull/$PR")" ||
    die "could not list the open issues of $REPO to find the upgrade issue for PR #$PR"
  if [[ -n "$upgrade_issue" ]]; then
    conclusion=failure title="Waiting on upgrade issue #$upgrade_issue"
    SUMMARY="Upgrade issue #$upgrade_issue is open and makes this upgrade on an agent branch, so this PR doesn't merge. Review ($VERDICT): $SUMMARY"
  fi
fi

# Count earlier rounds before this run adds its own check run.
prior="$(review_failures "$REPO" "$PR")"

# fix only runs on issue branches (gate.sh pr-fix refuses any other head and
# only logs a notice), so a `changes` round on an agent PR whose head is another
# branch goes to the owner instead. Only that round needs the head branch, and it
# must be known before the follow-ups below decide whether the review is terminal.
# A failed lookup warns and leaves off_branch empty: fix is dispatched anyway,
# and the gate still guards it.
off_branch=""
if [[ "$VERDICT" == "changes" && "$KIND" == "agent" ]] && ((prior < MAX_ROUNDS)); then
  if head_branch="$(gh pr view "$PR" -R "$REPO" --json headRefName --jq '.headRefName')" && [[ -n "$head_branch" ]]; then
    if ! is_issue_branch "$head_branch"; then off_branch="$head_branch"; fi
  else
    warn "could not read the head branch of PR #$PR; dispatching fix without checking it is an issue branch"
  fi
fi

# Whether a changes verdict goes to the owner instead of fix. Renovate PRs are
# handled apart (an upgrade issue), so this is only read for the other kinds.
changes_escalates=0
if [[ "$KIND" != "agent" || -n "$off_branch" ]] || ((prior >= MAX_ROUNDS)); then changes_escalates=1; fi

comment_url=""
if [[ -n "${BODY_FILE:-}" && -s "$BODY_FILE" ]]; then
  {
    printf '## Agent review: %s\n\n' "$title"
    printf 'Reviewed commit %s.\n\n' "$HEAD_SHA"
    cat "$BODY_FILE"
  } >"$RUNNER_TEMP/review-comment.md"
  comment_url="$(gh pr comment "$PR" -R "$REPO" --body-file "$RUNNER_TEMP/review-comment.md")"
  comment_url="${comment_url##*$'\n'}"
fi

# File the review's follow-ups before the check run, so they exist before an
# approval can merge the PR. Nothing here may stop the check run or change the
# verdict, so every failure only warns. Only a terminal review files them: a
# changes round that dispatches fix leaves them in the comment, and the
# re-review prompt asks the review of the fixed head to repeat them in its own
# follow_ups; one it doesn't repeat is not filed.
terminal=0
case "$VERDICT" in
  pass | human) terminal=1 ;;
  changes) if ((changes_escalates)); then terminal=1; fi ;;
esac
if [[ -n "${FOLLOW_UPS_FILE:-}" && -s "$FOLLOW_UPS_FILE" ]]; then
  if [[ "$KIND" != "agent" ]]; then
    # Issues filed here are authored by the App, which triage trusts. A
    # Renovate review reads upstream release notes, which are untrusted.
    notice "ignoring review follow-ups on a $KIND PR; only agent PRs file issues"
  elif ((!terminal)); then
    notice "not filing review follow-ups on a $VERDICT round below the limit of $MAX_ROUNDS; they stay in the review comment"
  else
    filed="$(file_follow_ups "$REPO" "$PR" "$HEAD_SHA" "${comment_url:-https://github.com/$REPO/pull/$PR}" "$FOLLOW_UPS_FILE")" ||
      warn "filing follow-ups failed"
    list=""
    while IFS=' ' read -r status link; do
      case "$status" in
        filed) list+="- Filed: $link"$'\n' ;;
        existing) list+="- Already open: $link"$'\n' ;;
      esac
    done <<<"$filed"
    comment_id="${comment_url##*issuecomment-}"
    if [[ -n "$list" && -n "$comment_url" && "$comment_id" =~ ^[0-9]+$ ]]; then
      {
        cat "$RUNNER_TEMP/review-comment.md"
        printf '\n\n### Follow-ups\n\n%s' "$list"
      } >"$RUNNER_TEMP/review-comment-final.md"
      jq -n --rawfile body "$RUNNER_TEMP/review-comment-final.md" '{body: $body}' |
        gh api -X PATCH "repos/$REPO/issues/comments/$comment_id" --input - >/dev/null ||
        warn "could not add the follow-up links to the review comment"
    fi
  fi
fi

# A passing review on a PR the owner holds publishes `success` but must not
# leave auto-merge on: the owner's question is still open. Turn it off before
# the check run, because once the required check is green GitHub could merge
# the PR between the two calls. (A pass that the protected-paths override turned
# into human is handled after the check run, with the other escalating
# verdicts.) A failed label read is reported, not fatal, as for the held-PR
# rule below. A Renovate pass that waits on an upgrade issue publishes failure,
# and the hold path after the check run turns auto-merge off. The labels read
# here are reused below to clear a stale Renovate escalation.
labels_read=0
if [[ "$VERDICT" == "pass" && -z "$upgrade_issue" ]]; then
  if labels="$(gh pr view "$PR" -R "$REPO" --json labels --jq '.labels[].name')"; then
    labels_read=1
  else
    warn "could not read the labels of PR #$PR; not checking whether the owner holds it"
    labels=""
  fi
  if held="$(owner_hold "$labels")"; then
    disable_auto_merge "$REPO" "$PR"
    msg="PR #$PR: auto-merge turned off before the approval, labelled $held and waiting on the owner"
    log "$msg"
    summary "$msg"
  fi
fi

jq -n --arg sha "$HEAD_SHA" --arg c "$conclusion" --arg t "$title" --arg s "$SUMMARY" \
  '{name: "agent-review", head_sha: $sha, status: "completed", conclusion: $c,
    output: {title: $t, summary: $s}}' |
  gh api -X POST "repos/$REPO/check-runs" --input - --jq '.html_url'

summary "agent-review on $HEAD_SHA: $conclusion ($VERDICT). Earlier failed rounds: $prior."

# The upgrade issue is the next step for a Renovate PR that has one: no second
# issue, no label, no escalation, no ping. Only auto-merge (which Renovate's
# preset turns on) goes off.
if [[ -n "$upgrade_issue" ]]; then
  disable_auto_merge "$REPO" "$PR"
  msg="PR #$PR: waiting on upgrade issue #$upgrade_issue; failed the check for the $VERDICT verdict, auto-merge off requested"
  log "$msg"
  summary "$msg"
  exit 0
fi

# A final pass on a Renovate PR (not one the protected-paths override turned
# into human) ends an earlier escalation: without this, the escalation's
# agent-waiting would make the owner's next comment, even "merging this", file
# an upgrade issue. Only labels the Agent App added last come off; a label the
# owner added stays. Every failure only warns and leaves the labels. It uses
# the labels read before the check run, after auto-merge was turned off on a
# held PR.
if [[ "$VERDICT" == "pass" && "$KIND" == "renovate" ]]; then
  if ((!labels_read)); then
    warn "could not read the labels of PR #$PR; leaving any escalation labels"
  elif has_label "$labels" "$LABEL_WAITING"; then
    stale=""
    if ! labeler="$(latest_labeler "$REPO" "$PR" "$LABEL_WAITING")"; then
      warn "could not read who added $LABEL_WAITING to PR #$PR; leaving it"
    elif ! is_agent_bot "$labeler"; then
      log "$LABEL_WAITING on PR #$PR was added by ${labeler:-an unknown actor}; leaving it"
    else
      stale="$LABEL_WAITING"
      if has_label "$labels" "$LABEL_HUMAN"; then
        if ! labeler="$(latest_labeler "$REPO" "$PR" "$LABEL_HUMAN")"; then
          warn "could not read who added $LABEL_HUMAN to PR #$PR; leaving it"
        elif is_agent_bot "$labeler"; then
          stale+=",$LABEL_HUMAN"
        fi
      fi
    fi
    if [[ -n "$stale" ]]; then
      if gh issue edit "$PR" -R "$REPO" --remove-label "$stale" >/dev/null; then
        summary "PR #$PR passed review: removed the stale escalation labels $stale."
      else
        warn "could not remove $stale from PR #$PR"
      fi
    fi
  fi
fi

# A PR the owner already holds is not ours to act on: the comment and check run
# above report the verdict, but nothing dispatches a fix, adds a label or pings
# the owner again. The one exception is auto-merge: a verdict that would
# escalate on an unheld PR (human, changes on a non-agent PR or an agent PR off
# an issue branch, or changes at MAX_ROUNDS) still turns it off, as does a pass
# (above, before the check run), so a passing check can't merge a PR whose
# question the owner hasn't answered. The held path skips
# escalate's ready-for-human label and issue relabel too: they are part of the
# re-ping.
# Read the labels now, not at gate time: an escalation can land while
# the review runs. A Renovate `changes` verdict files an upgrade issue (only when
# none is open: see above) rather than acting on the PR, so it is not held back.
if [[ "$VERDICT" == "human" || ( "$VERDICT" == "changes" && "$KIND" != "renovate" ) ]]; then
  # A failed read is reported, not fatal: the verdict is already published, and
  # the follow-up then runs as it did before the hold rule.
  if ! labels="$(gh pr view "$PR" -R "$REPO" --json labels --jq '.labels[].name')"; then
    warn "could not read the labels of PR #$PR; not checking whether the owner holds it"
    labels=""
  fi
  if held="$(owner_hold "$labels")"; then
    msg="PR #$PR: no fix or escalation for the $VERDICT verdict, labelled $held and waiting on the owner"
    if [[ "$VERDICT" == "human" ]] || ((changes_escalates)); then
      disable_auto_merge "$REPO" "$PR"
      msg+="; auto-merge off requested"
    fi
    log "$msg"
    summary "$msg"
    exit 0
  fi
fi

case "$VERDICT" in
  pass) exit 0 ;;
  error)
    warn "review did not finish; re-run the review job or push a new commit"
    exit 0
    ;;
  human)
    # Only the model's own human verdict gets the Renovate reply path.
    reply=reply
    [[ "$protected_override" == "true" ]] && reply=""
    escalate "$REPO" "$PR" "agent review needs a human decision on this PR: $SUMMARY" "$reply"
    ;;
  changes)
    if [[ "$KIND" == "renovate" ]]; then
      # Renovate PRs never get fix: the migration is filed as an issue for
      # implement. The failing check keeps the PR from merging meanwhile.
      # The lookup above found no open upgrade issue (one would have ended the
      # script after the check run), so this files the first.
      pr_url="https://github.com/$REPO/pull/$PR"
      pr_title="$(gh pr view "$PR" -R "$REPO" --json title --jq '.title')"
      issue_url="$(file_upgrade_issue "$REPO" "$pr_url" "$pr_title" "${BODY_FILE:-/dev/null}")"
      [[ -n "$issue_url" ]] || die "could not file the upgrade issue for $pr_url"
      # A failed comment must not fail the step: the issue exists, so a re-run files nothing more.
      gh pr comment "$PR" -R "$REPO" \
        --body "Agent review found a migration this upgrade needs, so it is filed as $issue_url. This PR stays blocked until Renovate closes it." >/dev/null ||
        warn "could not link $issue_url on PR #$PR"
      summary "Filed upgrade issue $issue_url for $pr_url."
    elif [[ "$KIND" != "agent" ]]; then
      escalate "$REPO" "$PR" "agent review requested changes on this $KIND PR: $SUMMARY"
    elif ((prior >= MAX_ROUNDS)); then
      escalate "$REPO" "$PR" "agent review still requests changes after $prior fix rounds: $SUMMARY"
    elif [[ -n "$off_branch" ]]; then
      escalate "$REPO" "$PR" "agent review requested changes on this PR, which is on $off_branch; fix only runs on issue branches (agent/<issue-number>-<slug>): $SUMMARY"
    else
      dispatch "$REPO" fix "$PR" review
      summary "Dispatched fix (round $((prior + 1)) of $MAX_ROUNDS)."
    fi
    ;;
esac
