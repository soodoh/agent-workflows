# shellcheck shell=bash
# File the follow-ups an agent review lists (pre-existing bugs, deferred work)
# as needs-triage issues. Source this file after common.sh; don't run it.
#
# The titles and bodies are model output from reading a diff, so they only ever
# travel through files and quoted variables: never eval them or put them in a
# command string.

# Most issues created per review; the rest stay in the review comment. Matches
# with open issues create nothing, so they don't count.
MAX_FOLLOW_UPS="${MAX_FOLLOW_UPS:-5}"

# normalize_title TITLE: trimmed, single line, lowercase (the de-duplication key).
normalize_title() {
  local t="${1//$'\n'/ }"
  t="${t//$'\r'/ }"
  t="${t#"${t%%[![:space:]]*}"}"
  t="${t%"${t##*[![:space:]]}"}"
  lower "$t"
}

# file_follow_ups REPO PR HEAD_SHA SOURCE_URL FOLLOW_UPS_FILE
#   SOURCE_URL is the review comment, or the PR when there is no comment.
#   FOLLOW_UPS_FILE is a JSON array of {title, body}.
# Prints one line per follow-up that was filed or matched an open issue:
#   filed <url> | existing <url>
# With DRY_RUN=1 it creates nothing and prints `would-file <title>` instead.
# Every failure warns and moves on; it always returns 0.
file_follow_ups() {
  local repo="$1" pr="$2" sha="$3" source_url="$4" file="$5"
  [[ -s "$file" ]] || return 0
  if ! jq -e 'type == "array"' "$file" >/dev/null 2>&1; then
    warn "follow-ups are not a JSON array; not filing them"
    return 0
  fi

  local count
  count="$(jq 'length' "$file")"
  ((count > 0)) || return 0

  local open_issues
  if ! open_issues="$(gh issue list -R "$repo" --state open --limit 1000 --json number,title,url)"; then
    warn "could not list open issues; not filing $count follow-up(s) to avoid duplicates"
    return 0
  fi

  local seen="" i title norm body url created=0 capped=0
  for ((i = 0; i < count; i++)); do
    title="$(jq -r --argjson i "$i" '.[$i] | if (.title | type) == "string" then .title else "" end' "$file")"
    body="$(jq -r --argjson i "$i" '.[$i] | if (.body | type) == "string" then .body else "" end' "$file")"
    # One line within GitHub's 256 character limit, before the dedupe key is
    # taken, so a long title still matches the issue filed from it.
    title="${title//$'\n'/ }"
    title="${title//$'\r'/ }"
    title="${title:0:256}"
    norm="$(normalize_title "$title")"
    if [[ -z "$norm" ]]; then
      warn "follow-up $((i + 1)) has no title; skipping it"
      continue
    fi

    # Same title earlier in this review, or already open in the repo.
    url="$(awk -F '\t' -v k="$norm" '$1 == k { print $2; exit }' <<<"$seen")"
    if [[ -z "$url" ]]; then
      url="$(jq -r --arg t "$norm" \
        'map(select((.title | gsub("^\\s+|\\s+$"; "") | ascii_downcase) == $t)) | (.[0].url // empty)' \
        <<<"$open_issues")"
    fi
    if [[ -n "$url" ]]; then
      seen+="$norm"$'\t'"$url"$'\n'
      if [[ "$url" == "(dry run)" ]]; then printf 'would-skip %s (same title as an earlier follow-up)\n' "$title"; else printf 'existing %s\n' "$url"; fi
      continue
    fi

    if ((created >= MAX_FOLLOW_UPS)); then
      ((capped)) || warn "more than $MAX_FOLLOW_UPS new follow-ups; leaving the rest in the review comment"
      capped=1
      continue
    fi
    created=$((created + 1))

    if [[ "${DRY_RUN:-}" == "1" ]]; then
      seen+="$norm"$'\t'"(dry run)"$'\n'
      printf 'would-file %s\n' "$title"
      continue
    fi

    local issue_body="$RUNNER_TEMP/follow-up-$i.md"
    {
      printf 'Found by the agent review of #%s at commit %s: %s\n\n' "$pr" "$sha" "$source_url"
      printf '%s\n' "$body"
    } >"$issue_body"
    if url="$(gh issue create -R "$repo" --label "$LABEL_TRIAGE" --title "$title" --body-file "$issue_body")"; then
      url="${url##*$'\n'}"
      seen+="$norm"$'\t'"$url"$'\n'
      printf 'filed %s\n' "$url"
    else
      warn "could not file follow-up $((i + 1)); it stays in the review comment"
    fi
  done
  return 0
}
