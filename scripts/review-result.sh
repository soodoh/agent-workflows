#!/usr/bin/env bash
# Publish a review verdict: a PR comment, the agent-review check run on the
# head SHA, then the follow-up (dispatch fix, hand the PR to the owner, or file
# an upgrade issue for a Renovate PR).
#
# Environment:
#   REPO, PR, HEAD_SHA   the pull request and the commit that was reviewed
#   KIND                 agent | renovate (who wrote the PR)
#   VERDICT              pass | changes | human | error
#   SUMMARY              one or two sentences for the check run
#   BODY_FILE            markdown findings to post as the PR comment, and as the
#                        upgrade issue body for a Renovate `changes` verdict (optional)
#   MAX_ROUNDS           change-request rounds before escalating (default 2)
#   PROTECTED_PATHS      space-separated path prefixes that always need the owner
#                        (default ".github/"; empty turns the check off)
#   GH_TOKEN             Agent App token: pull_requests, issues, checks and actions write
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO PR HEAD_SHA KIND VERDICT
MAX_ROUNDS="${MAX_ROUNDS:-2}"
SUMMARY="${SUMMARY:-}"
PROTECTED_PATHS="${PROTECTED_PATHS-.github/}"

# A passing review can't merge changes to protected paths: the ruleset's
# code-owner rule doesn't reliably hold them with 0 required approvals, so the
# check fails and the owner merges after reading the change.
if [[ "$VERDICT" == "pass" && -n "$PROTECTED_PATHS" ]]; then
  files="$(gh api --paginate "repos/$REPO/pulls/$PR/files?per_page=100" --jq '.[].filename')"
  for prefix in $PROTECTED_PATHS; do
    hit=""
    while IFS= read -r file; do
      if [[ "$file" == "$prefix"* ]]; then hit="$file" && break; fi
    done <<<"$files"
    if [[ -n "$hit" ]]; then
      VERDICT=human
      SUMMARY="Changes $prefix (e.g. $hit), which needs the owner. Review: ${SUMMARY:-passed}"
      break
    fi
  done
fi

case "$VERDICT" in
  pass) conclusion=success title="Approved by agent review" ;;
  changes) conclusion=failure title="Changes requested by agent review" ;;
  human) conclusion=failure title="Needs a human decision" ;;
  # cancelled blocks the merge like failure but isn't counted as a review round.
  error) conclusion=cancelled title="Agent review did not finish" ;;
  *) die "unknown verdict: $VERDICT" ;;
esac
[[ -n "$SUMMARY" ]] || SUMMARY="$title."

# Count earlier rounds before this run adds its own check run.
prior="$(review_failures "$REPO" "$PR")"

if [[ -n "${BODY_FILE:-}" && -s "$BODY_FILE" ]]; then
  {
    printf '## Agent review: %s\n\n' "$title"
    printf 'Reviewed commit %s.\n\n' "$HEAD_SHA"
    cat "$BODY_FILE"
  } >"$RUNNER_TEMP/review-comment.md"
  gh pr comment "$PR" -R "$REPO" --body-file "$RUNNER_TEMP/review-comment.md" >/dev/null
fi

jq -n --arg sha "$HEAD_SHA" --arg c "$conclusion" --arg t "$title" --arg s "$SUMMARY" \
  '{name: "agent-review", head_sha: $sha, status: "completed", conclusion: $c,
    output: {title: $t, summary: $s}}' |
  gh api -X POST "repos/$REPO/check-runs" --input - --jq '.html_url'

summary "agent-review on $HEAD_SHA: $conclusion ($VERDICT). Earlier failed rounds: $prior."

case "$VERDICT" in
  pass) exit 0 ;;
  error)
    warn "review did not finish; re-run the review job or push a new commit"
    exit 0
    ;;
  human)
    escalate "$REPO" "$PR" "agent review needs a human decision on this PR: $SUMMARY"
    ;;
  changes)
    if [[ "$KIND" == "renovate" ]]; then
      # Renovate PRs never get fix: the migration is filed as an issue for
      # implement. The failing check keeps the PR from merging meanwhile.
      pr_url="https://github.com/$REPO/pull/$PR"
      existing="$(open_issue_for_pr "$REPO" "$pr_url")"
      if [[ -n "$existing" ]]; then
        summary "Upgrade issue #$existing already open for $pr_url; filed nothing."
      else
        pr_title="$(gh pr view "$PR" -R "$REPO" --json title --jq '.title')"
        issue_url="$(file_upgrade_issue "$REPO" "$pr_url" "$pr_title" "${BODY_FILE:-/dev/null}")"
        [[ -n "$issue_url" ]] || die "could not file the upgrade issue for $pr_url"
        # A failed comment must not fail the step: the issue exists, so a re-run files nothing more.
        gh pr comment "$PR" -R "$REPO" \
          --body "Agent review found a migration this upgrade needs, so it is filed as $issue_url. This PR stays blocked until Renovate closes it." >/dev/null ||
          warn "could not link $issue_url on PR #$PR"
        summary "Filed upgrade issue $issue_url for $pr_url."
      fi
    elif [[ "$KIND" != "agent" ]]; then
      escalate "$REPO" "$PR" "agent review requested changes on this $KIND PR: $SUMMARY"
    elif ((prior >= MAX_ROUNDS)); then
      escalate "$REPO" "$PR" "agent review still requests changes after $prior fix rounds: $SUMMARY"
    else
      dispatch "$REPO" fix "$PR" review
      summary "Dispatched fix (round $((prior + 1)) of $MAX_ROUNDS)."
    fi
    ;;
esac
