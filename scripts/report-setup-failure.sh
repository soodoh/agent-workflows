#!/usr/bin/env bash
# Comment on an issue (implement) or PR (fix) when agent setup failed, once per
# failure streak. A streak is a run of setup failures with no other agent
# comment between them: if the latest agent comment on the issue or PR is
# already a setup-failure comment (it carries SETUP_FAILURE_MARKER), stay quiet.
# Any later agent comment ends the streak. A run that gets through setup posts
# one (its run notes, or the no-PR marker), so the next failure pings again.
#
# Agent comments are the Agent App bot's (AGENT_BOT, the fix job's token) and
# github-actions[bot]'s (implement's release job posts with github.token).
#
# Environment:
#   REPO, NUMBER  the issue (KIND=implement) or pull request (KIND=fix)
#   KIND          implement or fix
#   RUN_URL       this run's URL
#   REASON        the fix run's reason (KIND=fix)
#   GH_TOKEN      a token that can comment: issues write (implement), or
#                 pull_requests and issues write (fix)
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO NUMBER KIND RUN_URL

case "$KIND" in
  implement)
    body="@soodoh agent setup failed before the session started, so no code was written: $RUN_URL. The issue keeps \`$LABEL_READY\`, and the daily sweep will retry it. Further setup failures stay quiet until another agent comment follows this one."
    cmd=(issue comment)
    ;;
  fix)
    require_env REASON
    body="@soodoh agent setup failed before the fix session started, so nothing was pushed: $RUN_URL. Nothing retries a fix automatically. To run it again: \`gh workflow run agents.yml --ref main -f task=fix -f number=$NUMBER -f reason=$REASON\`. Further setup failures stay quiet until another agent comment follows this one."
    cmd=(pr comment)
    ;;
  *) die "KIND must be implement or fix, got: $KIND" ;;
esac

# The latest agent comment's body, as one JSON string; empty if there is none.
# A failed read posts anyway: a repeated ping beats silence.
if ! last="$(gh api --paginate "repos/$REPO/issues/$NUMBER/comments?per_page=100" \
  --jq ".[] | select(.user.login == \"$AGENT_BOT\" or .user.login == \"github-actions[bot]\") | .body | tojson" |
  tail -n 1)"; then
  warn "could not read the comments on #$NUMBER; posting the setup-failure comment anyway"
  last=""
fi

if [[ "$last" == *"$SETUP_FAILURE_MARKER"* ]]; then
  notice "#$NUMBER already has an unanswered setup-failure comment; not pinging again"
  summary "- Agent setup failed again on #$NUMBER; its latest agent comment is already a setup-failure comment, so there is no new ping."
  exit 0
fi

gh "${cmd[@]}" "$NUMBER" -R "$REPO" --body "$body
$SETUP_FAILURE_MARKER" >/dev/null
summary "- Agent setup failed on #$NUMBER; commented for the owner."
