#!/usr/bin/env bash
# Carry a passing agent-review over to a new PR head that only merges the base
# in (as `gh pr update-branch` does), so the full review doesn't run again on
# an unchanged PR diff. Two modes, run by separate jobs of review.yml:
#
#   carry-review.sh compare   git only, no token. Run in a clone that has
#                             HEAD_SHA and origin/BASE_REF with full history.
#   carry-review.sh publish   API only. Checks the first parent's review and
#                             posts the carried check run on HEAD_SHA.
#
# It carries over only when all of these hold; otherwise, or on any git or API
# error, it prints carry=false (a missing input exits 1 instead) and the full
# review runs:
#   - (compare) HEAD_SHA is a merge commit with exactly two parents
#   - (compare) the second parent is an ancestor of origin/BASE_REF
#   - (compare) the PR's own diff is unchanged: `git diff --raw --no-abbrev
#     --no-renames` from the merge base with origin/BASE_REF is identical for
#     the first parent and for HEAD_SHA. Raw diffs compare modes and blob ids
#     per path, so whitespace-only, binary and mode changes all count (git
#     patch-id ignores whitespace).
#   - (publish) the Agent App's latest agent-review check run on the first
#     parent concluded success
#
# compare only reads git objects; it never runs anything from the checkout.
#
# Environment:
#   compare: HEAD_SHA, BASE_REF
#   publish: REPO, HEAD_SHA, FROM (the first parent compare printed),
#            GH_TOKEN (Agent App token: checks write)
# Prints carry=true|false and reason=<text>; compare also prints from=<SHA>
# when carry=true. Stdout holds only these key=value lines: the check run's
# response is discarded.
set -Eeuo pipefail
# inherit_errexit needs bash 4.4, and dev/test.sh runs this script under macOS's
# bash 3.2. Without it, the ERR trap below (inherited through set -E) still
# fails a command substitution, so the guard only keeps -e from being the one
# that does it on newer bash.
shopt -s inherit_errexit 2>/dev/null || true
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

mode="${1:-}"

no_carry() {
  out carry false
  out reason "$1"
  log "full review: $1"
  summary "agent-review not carried over: $1"
  exit 0
}

# Any unexpected error means a full review, never a carried check. Inside a
# command substitution the trap only fails the subshell, so the error reaches
# the caller's assignment instead of being captured as output.
on_err() {
  ((BASH_SUBSHELL == 0)) || exit 1
  no_carry "an error occurred in $mode"
}
trap on_err ERR

is_sha() { [[ "$1" =~ ^[0-9a-f]{40}$ ]]; }

compare() {
  require_env HEAD_SHA BASE_REF
  is_sha "$HEAD_SHA" || no_carry "head '$HEAD_SHA' is not a full commit SHA"
  local base="origin/$BASE_REF" line parents prev merged before after
  git rev-parse --verify -q "$base^{commit}" >/dev/null || no_carry "$base is not available"
  git rev-parse --verify -q "$HEAD_SHA^{commit}" >/dev/null || no_carry "$HEAD_SHA is not available"

  line="$(git rev-list --parents -n 1 "$HEAD_SHA")"
  read -r -a parents <<<"$line"
  ((${#parents[@]} == 3)) || no_carry "$HEAD_SHA is not a merge commit with exactly two parents"
  prev="${parents[1]}"
  merged="${parents[2]}"

  git merge-base --is-ancestor "$merged" "$base" ||
    no_carry "the second parent $merged is not on $base"

  before="$(own_diff "$base" "$prev")"
  after="$(own_diff "$base" "$HEAD_SHA")"
  [[ "$before" == "$after" ]] || no_carry "the PR's own diff changed between $prev and $HEAD_SHA"

  out carry true
  out from "$prev"
  out reason "$HEAD_SHA only merges $base into $prev and the PR's own diff is unchanged"
}

# own_diff BASE COMMIT: COMMIT's changes since its merge base with BASE.
own_diff() {
  local mb
  mb="$(git merge-base "$1" "$2")"
  git diff --raw --no-abbrev --no-renames "$mb" "$2"
}

publish() {
  require_env REPO HEAD_SHA FROM
  is_sha "$HEAD_SHA" || no_carry "head '$HEAD_SHA' is not a full commit SHA"
  is_sha "$FROM" || no_carry "first parent '$FROM' is not a full commit SHA"
  local slug conclusion
  slug="$(agent_app_slug)"
  conclusion="$(gh api "repos/$REPO/commits/$FROM/check-runs?check_name=agent-review&filter=all&per_page=100" \
    --jq "[.check_runs[] | select(.app.slug == \"$slug\")] | sort_by(.id) | last | .conclusion // \"none\"")"
  [[ "$conclusion" == "success" ]] ||
    no_carry "the latest agent-review from $slug on $FROM is $conclusion, not success"

  jq -n --arg sha "$HEAD_SHA" --arg from "$FROM" \
    '{name: "agent-review", head_sha: $sha, status: "completed", conclusion: "success",
      output: {title: ("Carried over from " + $from[0:12]),
               summary: ("This commit only merges the base branch into " + $from +
                 ", which passed agent review, and the PR'"'"'s own diff is unchanged, so the review was not run again.")}}' |
    gh api -X POST "repos/$REPO/check-runs" --input - >/dev/null

  out carry true
  out reason "agent-review carried over from $FROM"
  summary "agent-review carried over from $FROM to $HEAD_SHA: the new head only merges the base in, and the PR's own diff is unchanged."
}

case "$mode" in
  compare) compare ;;
  publish) publish ;;
  *) die "usage: carry-review.sh compare|publish" ;;
esac
