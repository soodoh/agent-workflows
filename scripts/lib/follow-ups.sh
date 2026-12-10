# shellcheck shell=bash
# File the follow-ups an agent review lists (pre-existing bugs, deferred work)
# as needs-triage issues. Source this file after common.sh; don't run it.
#
# The titles and bodies are model output from reading a diff, so they only ever
# travel through files and quoted variables: never eval them or put them in a
# command string.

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
# At most 5 issues are created per review (a fixed bound on what a runaway or
# prompt-injected review can do, so it is not configurable); the rest stay in
# the review comment. Matches with open issues create nothing, so they don't
# count. A title that repeats an earlier one in the same review is skipped
# without a line.
# Every failure warns and moves on; it always returns 0.
file_follow_ups() {
  local repo="$1" pr="$2" sha="$3" source_url="$4" file="$5"
  local max=5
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

  # Normalized titles already handled in this review. An indexed array scanned
  # linearly (bash 3.2 has no associative arrays; the lists are small). The
  # titles are model output, so they are only ever compared as quoted strings:
  # never subscripts, eval or patterns.
  local -a seen=()
  local i prev title norm body url created=0 dup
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

    # Same title earlier in this review: it is already listed.
    # ${seen[@]+...} expands an empty array safely under set -u on bash 3.2.
    dup=0
    for prev in ${seen[@]+"${seen[@]}"}; do
      if [[ "$prev" == "$norm" ]]; then
        dup=1
        break
      fi
    done
    ((dup == 0)) || continue
    seen+=("$norm")

    # Already open in the repo.
    url="$(jq -r --arg t "$norm" \
      'map(select((.title | gsub("^\\s+|\\s+$"; "") | ascii_downcase) == $t)) | (.[0].url // empty)' \
      <<<"$open_issues")"
    if [[ -n "$url" ]]; then
      printf 'existing %s\n' "$url"
      continue
    fi

    if ((created >= max)); then
      warn "not filed (cap of $max reached; left in the review comment): $title"
      continue
    fi
    created=$((created + 1))

    if [[ "${DRY_RUN:-}" == "1" ]]; then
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
      printf 'filed %s\n' "$url"
    else
      warn "could not file follow-up $((i + 1)); it stays in the review comment"
    fi
  done
  return 0
}
