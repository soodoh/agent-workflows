#!/usr/bin/env bash
# Append RETRO_MARKER to each run-notes comment in NOTES_FILE (written by
# retro-due.sh), so retro-due.sh no longer counts them as pending. Notes
# posted after the retro collected its input stay unmarked for the next one.
#
# Environment:
#   REPO        owner/name
#   NOTES_FILE  pending notes JSON from retro-due.sh
#   GH_TOKEN    Agent App token with issues and pull_requests write
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO NOTES_FILE
marked=0
for id in $(jq -r '.[].id' "$NOTES_FILE"); do
  [[ "$id" =~ ^[0-9]+$ ]] || die "bad comment id: $id"
  body="$(gh api "repos/$REPO/issues/comments/$id" --jq .body)"
  if [[ "$body" == *"$RETRO_MARKER"* ]]; then continue; fi
  gh api -X PATCH "repos/$REPO/issues/comments/$id" -f body="$body"$'\n\n'"$RETRO_MARKER" >/dev/null
  marked=$((marked + 1))
done
log "marked $marked run note(s) as reviewed"
summary "Marked $marked run note(s) as reviewed."
