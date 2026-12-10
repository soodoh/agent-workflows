#!/usr/bin/env bash
# Revoke an installation token (DELETE /installation/token). Runs as the last
# step of a session job and holds only the token, never the App private key.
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

# The token goes through a curl config on stdin, so it is never in argv.
code="$(curl -q -sS -o /dev/null -w '%{http_code}' --max-time 30 --retry 3 -X DELETE -K - <<EOF || true
url = "${api%/}/installation/token"
header = "Authorization: Bearer $TOKEN"
header = "Accept: application/vnd.github+json"
header = "X-GitHub-Api-Version: 2022-11-28"
header = "User-Agent: agent-workflows-revoke-token"
EOF
)"
case "$code" in
  204) log "Revoked the App token." ;;
  401) log "The App token was already revoked or expired." ;;
  *) warn "Could not revoke the App token (HTTP ${code:-none}); it expires within the hour." ;;
esac
