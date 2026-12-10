#!/usr/bin/env bash
# Print the owner's decisions on an issue or PR: its comments written by the owner
# and not edited by anyone else. The review prompt runs this, so the model doesn't
# choose whose comments count. The owner login is a literal, not AGENT_OWNER: the
# session can set environment variables on the command it runs.
#
# Usage: owner-comments.sh <owner/repo> <number>
#
# The author filter alone isn't enough: GitHub keeps a comment's author when
# someone else edits it, and an App or account with write access can edit another
# user's comment. GraphQL exposes the last editor, so a comment edited by anyone
# but the owner is dropped. Each comment prints as
#   [created <time>] or [created <time>, edited <time>] <url>
# followed by its body, so a later edit counts as the comment's date.
set -euo pipefail
owner=soodoh

repo="${1:?usage: owner-comments.sh <owner/repo> <number>}"
number="${2:?usage: owner-comments.sh <owner/repo> <number>}"
[[ "$repo" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] || { echo "bad repo: $repo" >&2; exit 2; }
[[ "$number" =~ ^[0-9]+$ ]] || { echo "bad number: $number" >&2; exit 2; }

# shellcheck disable=SC2016 # $owner, $name etc. are GraphQL variables, not shell
query='query($owner: String!, $name: String!, $number: Int!, $endCursor: String) {
  repository(owner: $owner, name: $name) {
    issueOrPullRequest(number: $number) {
      ... on Issue { comments(first: 100, after: $endCursor) { ...page } }
      ... on PullRequest { comments(first: 100, after: $endCursor) { ...page } }
    }
  }
}
fragment page on IssueCommentConnection {
  pageInfo { hasNextPage endCursor }
  nodes { author { login } editor { login } createdAt lastEditedAt url body }
}'

gh api graphql --paginate \
  -F owner="${repo%%/*}" -F name="${repo##*/}" -F number="$number" -f query="$query" \
  --jq '.data.repository.issueOrPullRequest.comments.nodes[]
    | select(.author.login == "'"$owner"'" and (.editor == null or .editor.login == "'"$owner"'"))
    | "[created \(.createdAt)\(if .lastEditedAt then ", edited \(.lastEditedAt)" else "" end)] \(.url)\n\(.body)\n"'
