#!/usr/bin/env bash
# Revoke an installation token (DELETE /installation/token). Runs as the last
# step of a session job (in smoke, just before the check that the token is
# revoked) and of the post-session jobs that mint their own token (implement's
# check-pr, fix's escalate-conflict and rereview-owner), and holds only the
# token, never the App private key.
# A token that is already revoked or expired (HTTP 401) counts as done. Other
# failures only warn, because the token expires within the hour anyway and a
# failed teardown must not change the job's result.
#
# Environment:
#   TOKEN          the installation token; empty skips (setup failed before minting)
#   GITHUB_API_URL API base (default https://api.github.com)
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

if [[ -z "${TOKEN:-}" ]]; then
  log "No token to revoke."
  exit 0
fi
echo "::add-mask::$TOKEN"
api="${GITHUB_API_URL:-https://api.github.com}"

code="$(api_curl "$TOKEN" DELETE "${api%/}/installation/token" /dev/null --retry 3)" || true
case "$code" in
  204) log "Revoked the App token." ;;
  401) log "The App token was already revoked or expired." ;;
  *) warn "Could not revoke the App token (HTTP ${code:-none}); it expires within the hour." ;;
esac
