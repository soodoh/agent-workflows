#!/usr/bin/env bash
# Deterministic guards that run before any agent step.
#
# Usage:
#   gate.sh actor ACTOR [--allow-renovate]
#   gate.sh issue implement|to-tickets|triage REPO NUMBER
#   gate.sh pr-review REPO NUMBER
#   gate.sh pr-fix REPO NUMBER
#
# Set ACTOR in the environment to also check the triggering actor in the
# issue and pr modes. Set REASON (review|ci|owner|conflict) for pr-fix: a PR
# labelled ready-for-human or agent-waiting is refused unless REASON is owner
# (an empty or missing REASON counts as not owner).
#
# Every mode prints key=value lines (and writes them to GITHUB_OUTPUT):
# ok=true|false, reason=<text>, plus mode-specific keys. A refusal exits 0 so
# unrelated events skip quietly; errors exit non-zero.
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

refuse() {
  out ok false
  out reason "$1"
  notice "skipped: $1"
  summary "Skipped: $1"
  exit 0
}

check_actor() {
  local actor="$1" allow_renovate="${2:-}"
  [[ -n "$actor" ]] || refuse "no triggering actor"
  if is_trusted "$actor"; then return 0; fi
  if [[ "$allow_renovate" == "--allow-renovate" ]] && is_renovate "$actor"; then
    return 0
  fi
  refuse "actor $actor is not $AGENT_OWNER or $AGENT_BOT"
}

check_number() {
  [[ "$1" =~ ^[0-9]+$ ]] || refuse "'$1' is not an issue or PR number"
  out number "$1"
}

maybe_check_actor() {
  if [[ -n "${ACTOR:-}" ]]; then check_actor "$ACTOR" "$@"; fi
}

# The latest ready-for-agent labeler must be the owner or the Agent App, and
# must be the owner when someone else wrote the issue.
check_labeler() {
  local repo="$1" number="$2" author="$3" labeler
  labeler="$(latest_labeler "$repo" "$number" "$LABEL_READY")"
  [[ -n "$labeler" ]] || refuse "no '$LABEL_READY' label event found on #$number"
  is_trusted "$labeler" || refuse "'$LABEL_READY' on #$number was added by $labeler"
  if ! is_trusted "$author" && ! is_owner "$labeler"; then
    refuse "#$number is by $author, so only $AGENT_OWNER can mark it '$LABEL_READY' (was $labeler)"
  fi
}

gate_issue() {
  local stage="$1" repo="$2" number="$3"
  local json state labels body author title is_pr
  check_number "$number"
  maybe_check_actor

  json="$(gh api "repos/$repo/issues/$number")"
  state="$(jq -r '.state' <<<"$json")"
  labels="$(jq -r '.labels[].name' <<<"$json")"
  body="$(jq -r '.body // ""' <<<"$json")"
  author="$(jq -r '.user.login' <<<"$json")"
  title="$(jq -r '.title' <<<"$json")"
  is_pr="$(jq -r 'has("pull_request")' <<<"$json")"

  [[ "$is_pr" == "false" ]] || refuse "#$number is a pull request"
  [[ "$state" == "open" ]] || refuse "#$number is $state"
  has_label "$labels" "$LABEL_WORKING" && refuse "#$number is already '$LABEL_WORKING'"
  has_label "$labels" "$LABEL_WAITING" && refuse "#$number is '$LABEL_WAITING' on the owner"

  case "$stage" in
    implement)
      has_label "$labels" "$LABEL_READY" || refuse "#$number is not '$LABEL_READY'"
      is_spec "$body" && refuse "#$number is a spec; /to-tickets handles it"
      has_label "$labels" "$LABEL_MAP" && refuse "#$number is a '$LABEL_MAP'"
      check_labeler "$repo" "$number" "$author"
      local blockers prs
      blockers="$(open_blockers "$repo" "$number")"
      [[ "$blockers" == "0" ]] || refuse "#$number has $blockers open blocker(s)"
      prs="$(open_agent_prs "$repo" "$number" | tr '\n' ' ')"
      [[ -z "${prs// /}" ]] || refuse "#$number already has an open agent PR: $prs"
      if has_label "$labels" "$LABEL_TIER_STRONG" || has_label "$labels" "$LABEL_OPUS"; then
        out tier "$TIER_STRONG"
      else
        out tier "$TIER_STANDARD"
      fi
      out branch "agent/$number-$(slugify "$title")"
      ;;
    to-tickets)
      has_label "$labels" "$LABEL_READY" || refuse "#$number is not '$LABEL_READY'"
      is_spec "$body" || refuse "#$number is not a spec (see is_spec in scripts/lib/common.sh)"
      # Published specs keep ready-for-agent; a second run would duplicate tickets.
      local subs
      subs="$(jq -r '.sub_issues_summary.total // 0' <<<"$json")"
      [[ "$subs" == "0" ]] || refuse "#$number already has $subs sub-issue(s); its tickets are published"
      check_labeler "$repo" "$number" "$author"
      out tier "$TIER_STRONG"
      ;;
    triage)
      out tier "$TIER_STRONG"
      ;;
    *) die "unknown issue stage: $stage" ;;
  esac

  if is_trusted "$author"; then out author_trusted true; else out author_trusted false; fi
  out author "$author"
  out ok true
  out reason "#$number passed the $stage guards"
}

pr_json() {
  gh pr view "$2" -R "$1" --json number,state,isDraft,author,headRefName,headRefOid,baseRefName,headRepository,headRepositoryOwner,labels
}

same_repo() {
  local repo="$1" json="$2" head
  head="$(jq -r '"\(.headRepositoryOwner.login)/\(.headRepository.name)"' <<<"$json")"
  same_login "$head" "$repo"
}

gate_pr_review() {
  local repo="$1" number="$2" json author kind base
  check_number "$number"
  maybe_check_actor --allow-renovate
  json="$(pr_json "$repo" "$number")"
  [[ "$(jq -r '.state' <<<"$json")" == "OPEN" ]] || refuse "PR #$number is not open"
  [[ "$(jq -r '.isDraft' <<<"$json")" == "false" ]] || refuse "PR #$number is a draft"
  same_repo "$repo" "$json" || refuse "PR #$number comes from a fork"
  author="$(normalize_login "$(jq -r '.author.login' <<<"$json")")"
  if is_agent_bot "$author"; then
    kind=agent
  elif is_renovate "$author"; then
    kind=renovate
  elif same_login "$author" "$AGENT_OWNER"; then
    # agent-review is a required check, so the owner's own PRs get a passing
    # check without a model review.
    kind=owner
  else
    refuse "PR #$number is by $author, not $AGENT_BOT, $RENOVATE_BOT or $AGENT_OWNER"
  fi
  base="$(jq -r '.baseRefName' <<<"$json")"
  [[ "$base" =~ ^[A-Za-z0-9._/-]+$ ]] || refuse "PR #$number targets an unusual base branch: $base"
  out kind "$kind"
  out head_sha "$(jq -r '.headRefOid' <<<"$json")"
  out head_ref "$(jq -r '.headRefName' <<<"$json")"
  out base_ref "$base"
  out ok true
  out reason "PR #$number by $author passed the review guards"
}

gate_pr_fix() {
  local repo="$1" number="$2" json author head tier="$TIER_STANDARD" issue held
  check_number "$number"
  maybe_check_actor
  json="$(pr_json "$repo" "$number")"
  [[ "$(jq -r '.state' <<<"$json")" == "OPEN" ]] || refuse "PR #$number is not open"
  same_repo "$repo" "$json" || refuse "PR #$number comes from a fork"
  author="$(normalize_login "$(jq -r '.author.login' <<<"$json")")"
  is_agent_bot "$author" || refuse "PR #$number is by $author, not $AGENT_BOT"
  head="$(jq -r '.headRefName' <<<"$json")"
  # A fix agent works from the issue the PR closes, so a branch without an
  # issue number (agent/skills-sync, say) is never fixed.
  is_issue_branch "$head" || refuse "PR #$number is on $head, not an issue branch (agent/<issue-number>-<slug>)"
  # Only the owner's reply may resume a PR the owner holds.
  if [[ "${REASON:-}" != "owner" ]] && held="$(owner_hold "$(jq -r '.labels[].name' <<<"$json")")"; then
    refuse "PR #$number is labelled '$held', so only reason=owner may fix it (fix reason: ${REASON:-unset})"
  fi
  if jq -e --arg l1 "$LABEL_TIER_STRONG" --arg l2 "$LABEL_OPUS" 'any(.labels[]; .name == $l1 or .name == $l2)' <<<"$json" >/dev/null; then
    tier="$TIER_STRONG"
  else
    local issue_labels
    while read -r issue; do
      [[ -n "$issue" ]] || continue
      issue_labels="$(gh issue view "$issue" -R "$repo" --json labels --jq '.labels[].name')"
      if has_label "$issue_labels" "$LABEL_TIER_STRONG" || has_label "$issue_labels" "$LABEL_OPUS"; then
        tier="$TIER_STRONG"
      fi
    done < <(closing_issues "$repo" "$number" || true)
  fi
  out head_ref "$head"
  out head_sha "$(jq -r '.headRefOid' <<<"$json")"
  out base_ref "$(jq -r '.baseRefName' <<<"$json")"
  out tier "$tier"
  out ok true
  out reason "PR #$number passed the fix guards"
}

mode="${1:-}"
shift || true
case "$mode" in
  actor)
    check_actor "${1:-}" "${2:-}"
    out ok true
    out reason "actor ${1:-} is allowed"
    ;;
  issue) gate_issue "$@" ;;
  pr-review) gate_pr_review "$@" ;;
  pr-fix) gate_pr_fix "$@" ;;
  *) die "usage: gate.sh actor|issue|pr-review|pr-fix ..." ;;
esac
