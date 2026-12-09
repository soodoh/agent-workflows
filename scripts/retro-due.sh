#!/usr/bin/env bash
# Decide whether a retro is due, from the Agent App's run-notes comments.
#
# Every agent run ends with a `## Run notes` comment, and the retro appends
# RETRO_MARKER to each note it reviewed, so the unmarked notes are the runs
# since the last retro. A retro is due when THRESHOLD or more notes are
# pending, or when the oldest pending note is MAX_AGE_DAYS old (the fallback
# for quiet weeks). With FORCE=1 (a manual dispatch) it always runs.
#
# Outputs: run=true|false, reason, pending (count), since (ISO time the
# retro's window starts). Writes the pending notes to NOTES_FILE as a JSON
# array of {id, html_url, created_at, body}, for collect-retro.sh and for
# marking them afterwards.
#
# Environment:
#   REPO           owner/name
#   NOTES_FILE     output file for the pending notes
#   THRESHOLD      pending notes that make a retro due (default 10)
#   MAX_AGE_DAYS   age of the oldest pending note that makes it due (default 7)
#   DAYS           window start when no retro has run yet (default 7)
#   LOOKBACK_DAYS  notes older than this are ignored (default 30)
#   FORCE=1        run regardless
#   GH_TOKEN       token that can read issue and PR comments
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO NOTES_FILE
THRESHOLD="${THRESHOLD:-10}"
MAX_AGE_DAYS="${MAX_AGE_DAYS:-7}"
DAYS="${DAYS:-7}"
LOOKBACK_DAYS="${LOOKBACK_DAYS:-30}"
for v in THRESHOLD MAX_AGE_DAYS DAYS LOOKBACK_DAYS; do
  [[ "${!v}" =~ ^[0-9]+$ ]] || die "$v must be a whole number"
done

lookback="$(jq -rn --argjson d "$LOOKBACK_DAYS" 'now - $d * 86400 | todate')"
notes="$(gh api --paginate "repos/$REPO/issues/comments?since=$lookback&per_page=100" \
  --jq ".[] | select(.user.login == \"$AGENT_BOT\" and (.body | test(\"(?m)^#+ *Run notes\")) and (.body | startswith(\"## Agent review\") | not))
    | {id, html_url, created_at, updated_at, body}" | jq -s .)"

pending_json="$(jq --arg m "$RETRO_MARKER" \
  '[.[] | select(.body | contains($m) | not) | {id, html_url, created_at, body}] | sort_by(.created_at)' <<<"$notes")"
printf '%s\n' "$pending_json" >"$NOTES_FILE"

IFS=$'\t' read -r pending oldest_age since < <(jq -r --arg m "$RETRO_MARKER" --argjson days "$DAYS" '
  ([.[] | select(.body | contains($m) | not)]) as $p |
  ([.[] | select(.body | contains($m)) | .updated_at] | max) as $last |
  ($p | map(.created_at) | min) as $oldest |
  [ ($p | length),
    (if $oldest then ((now - ($oldest | fromdateiso8601)) / 86400 | floor) else 0 end),
    ([ ($last // (now - $days * 86400 | todate)), ($oldest // empty) ] | min) ]
  | @tsv' <<<"$notes")

out pending "$pending"
out since "$since"

run=false
if [[ "${FORCE:-}" == "1" ]]; then
  run=true
  reason="manual run; $pending pending run note(s)"
elif ((pending >= THRESHOLD)); then
  run=true
  reason="$pending pending run notes (threshold $THRESHOLD)"
elif ((pending > 0 && oldest_age >= MAX_AGE_DAYS)); then
  run=true
  reason="$pending pending run note(s), the oldest $oldest_age days old"
else
  reason="$pending pending run note(s), the oldest $oldest_age days old; not due"
fi
out run "$run"
out reason "$reason"
summary "Retro: $reason"
