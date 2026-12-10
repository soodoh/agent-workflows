#!/usr/bin/env bash
# Offline test for the owner-hold rules, run against a stub `gh` that logs its
# calls and prints canned output: review-result.sh must not follow up on a PR
# labelled ready-for-human or agent-waiting, and gate.sh pr-fix must refuse such
# a PR unless the fix reason is owner.
#
# Usage: dev/test-hold.sh
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir "$work/bin"

# The stub prints output that is already filtered, as the real gh would for
# --jq. PR_LABELS (newline separated) are the labels of every PR it shows.
cat >"$work/bin/gh" <<'STUB'
#!/usr/bin/env bash
printf '%s\n' "$*" >>"$GH_LOG"
args=" $* "
case "$1 $2" in
  "pr view")
    if [[ "$args" == *" --jq "* ]]; then
      case "$args" in
        *"--json labels"*) printf '%s' "$PR_LABELS" ;;
        *autoMergeRequest*) echo false ;;
      esac
    else
      labels="$(jq -Rn --arg l "$PR_LABELS" '[$l | split("\n")[] | select(. != "") | {name: .}]')"
      jq -n --argjson labels "$labels" '{number: 7, state: "OPEN", isDraft: false,
        author: {login: "app/soodoh-agent"}, headRefName: "agent/7-x", headRefOid: "abc",
        baseRefName: "main", headRepository: {name: "r"}, headRepositoryOwner: {login: "o"},
        labels: $labels}'
    fi
    ;;
  "api --paginate")
    case "$args" in
      */pulls/*/commits*) echo sha1 ;;
      */pulls/*/files*) echo src/a.sh ;;
    esac
    ;;
  "api -X") echo "https://example.test/check" ;;
  "api repos/"*) echo 0 ;;
esac
exit 0
STUB
chmod +x "$work/bin/gh"

export PATH="$work/bin:$PATH"
export GH_LOG="$work/gh.log"
export RUNNER_TEMP="$work" GITHUB_STEP_SUMMARY="$work/summary" GITHUB_OUTPUT="$work/output"
export AGENT_DISPATCH_WORKFLOW=agents.yml
printf 'Finding.\n' >"$work/body.md"

fails=0
check() { # check DESCRIPTION CONDITION_EXIT_CODE
  if [[ "$2" == 0 ]]; then echo "ok   $1"; else echo "FAIL $1"; fails=$((fails + 1)); fi
}
logged() { grep -qE -- "$1" "$GH_LOG"; }

review() { # review VERDICT KIND LABELS
  : >"$GH_LOG"
  PR_LABELS="$3" REPO=o/r PR=7 HEAD_SHA=abc KIND="$2" VERDICT="$1" SUMMARY=s BODY_FILE="$work/body.md" \
    timeout 60 "$root/scripts/review-result.sh" </dev/null >/dev/null 2>&1
}

for label in ready-for-human agent-waiting; do
  for verdict in changes human pass; do
    review "$verdict" agent "$label"
    logged 'pr comment 7 .*--body-file' && logged 'repos/o/r/check-runs' && ok=0 || ok=1
    check "$label, $verdict: posts the comment and the check run" "$ok"
    logged 'workflow run|pr edit|issue edit|--disable-auto|@soodoh' && ok=1 || ok=0
    check "$label, $verdict: no dispatch, label, auto-merge or ping" "$ok"
  done
done

review changes agent ""
logged 'workflow run agents.yml .*-f task=fix .*-f reason=review' && ok=0 || ok=1
check "no hold label, changes: dispatches fix reason=review" "$ok"

review human agent ""
logged 'pr edit 7 .*--add-label ready-for-human' && logged 'pr comment 7 .*--body @soodoh' && ok=0 || ok=1
check "no hold label, human: escalates" "$ok"

gate() { # gate REASON LABELS: prints the gate's key=value output
  : >"$GITHUB_OUTPUT"
  PR_LABELS="$2" REASON="$1" GITHUB_REPOSITORY=o/r AGENT_BOT="soodoh-agent[bot]" \
    timeout 60 "$root/scripts/gate.sh" pr-fix o/r 7 </dev/null 2>/dev/null
}

for label in ready-for-human agent-waiting; do
  for reason in review ci conflict ""; do
    out="$(gate "$reason" "$label")"
    grep -qx 'ok=false' <<<"$out" && grep -q "reason=.*$label" <<<"$out" && ok=0 || ok=1
    check "gate, $label, reason='${reason:-unset}': refused, naming the label" "$ok"
  done
  out="$(gate owner "$label")"
  grep -qx 'ok=true' <<<"$out" && ok=0 || ok=1
  check "gate, $label, reason=owner: allowed" "$ok"
done

for reason in review ci owner conflict ""; do
  out="$(gate "$reason" "")"
  grep -qx 'ok=true' <<<"$out" && ok=0 || ok=1
  check "gate, no hold label, reason='${reason:-unset}': allowed" "$ok"
done

((fails == 0)) || { echo "$fails check(s) failed" >&2; exit 1; }
echo "all checks passed"
