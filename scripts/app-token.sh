#!/usr/bin/env bash
# Mint a scoped installation token for the Agent App, without
# actions/create-github-app-token. That action's post step runs after the
# agent session and gets the private key again, and a session can reach a
# later step through $GITHUB_ENV or by rewriting the cached action code. This
# runs in one `run:` step, so the key is gone when the step ends.
#
# Signs an RS256 App JWT with openssl (the key goes through a pipe, never a
# file), looks up the installation on REPOSITORY, and creates a token limited
# to REPOSITORY plus REPOSITORIES and to PERMISSIONS. The JWT and the token are
# masked before anything else is written.
#
# Outputs (written to GITHUB_OUTPUT only, never printed): token, app-slug,
# installation-id, expires-at.
#
# Environment:
#   APP_ID         numeric App ID or client ID (vars.AGENT_APP_ID)
#   APP_KEY        PEM private key of the App
#   PERMISSIONS    permissions as name=level pairs, separated by spaces or
#                  commas, e.g. "contents=read pull-requests=write". A pair
#                  with no level ("checks=") is left out. At least one is
#                  required: a token without permissions gets every App
#                  permission.
#   REPOSITORY     owner/name the token is for (default GITHUB_REPOSITORY)
#   REPOSITORIES   extra repository names of the same owner, comma-separated
#   GITHUB_OUTPUT  step output file (required, so the token never reaches stdout)
#   GITHUB_API_URL API base (default https://api.github.com)
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env APP_ID APP_KEY PERMISSIONS GITHUB_OUTPUT
REPOSITORY="${REPOSITORY:-${GITHUB_REPOSITORY:-}}"
require_env REPOSITORY
api="${GITHUB_API_URL:-https://api.github.com}"
api="${api%/}"

[[ "$REPOSITORY" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]] || die "REPOSITORY must be owner/name"

# Repositories: the current one first, then the extras, without duplicates.
repos_json="$(jq -cn --arg main "${REPOSITORY#*/}" --arg extra "${REPOSITORIES:-}" '
  [$main] + ($extra | split(",") | map(gsub("^\\s+|\\s+$"; "")) | map(select(. != "")))
  | reduce .[] as $r ([]; if index([$r]) then . else . + [$r] end)')"
jq -e 'all(.[]; test("^[A-Za-z0-9._-]+$"))' <<<"$repos_json" >/dev/null ||
  die "REPOSITORIES must be repository names, without the owner"

# Permissions: "pull-requests=write" becomes {"pull_requests": "write"}.
perms_json='{}'
for pair in ${PERMISSIONS//,/ }; do
  [[ "$pair" != *= ]] || continue
  [[ "$pair" =~ ^([a-z_-]+)=(read|write|admin)$ ]] || die "bad permission '$pair'; use name=read or name=write"
  perms_json="$(jq -c --arg k "${BASH_REMATCH[1]//-/_}" --arg v "${BASH_REMATCH[2]}" '.[$k] = $v' <<<"$perms_json")"
done
[[ "$perms_json" != '{}' ]] || die "PERMISSIONS is empty; an unscoped token gets every App permission"

b64url() { openssl base64 -A | tr '+/' '-_' | tr -d '='; }

# GitHub allows a JWT up to 10 minutes; backdate iat for clock drift.
now="$(date +%s)"
header="$(printf '{"alg":"RS256","typ":"JWT"}' | b64url)"
payload="$(jq -cn --arg iss "$APP_ID" --argjson now "$now" \
  '{iat: ($now - 60), exp: ($now + 300), iss: (if ($iss | test("^[0-9]+$")) then ($iss | tonumber) else $iss end)}' | b64url)"
signature="$(printf '%s' "$header.$payload" |
  openssl dgst -sha256 -binary -sign <(printf '%s\n' "$APP_KEY") | b64url)" ||
  die "could not sign the App JWT; is APP_KEY a PEM private key?"
[[ -n "$signature" ]] || die "could not sign the App JWT; is APP_KEY a PEM private key?"
jwt="$header.$payload.$signature"
echo "::add-mask::$jwt"

# call METHOD PATH [BODY]: prints the response body, fails on a non-2xx status.
# Credentials go through a curl config on stdin, so they are never in argv.
call() {
  local method="$1" path="$2" resp code
  # Only reads are retried: a retried POST could mint a second token.
  local args=(--retry 3)
  [[ -z "${3:-}" ]] || args=(--data-binary "$3")
  resp="$(mktemp)"
  code="$(curl -q -sS -o "$resp" -w '%{http_code}' --max-time 30 \
    -X "$method" "${args[@]}" -K - <<EOF
url = "$api$path"
header = "Authorization: Bearer $jwt"
header = "Accept: application/vnd.github+json"
header = "X-GitHub-Api-Version: 2022-11-28"
header = "Content-Type: application/json"
header = "User-Agent: agent-workflows-app-token"
EOF
  )" || code=000
  if [[ "$code" != 2* ]]; then
    log "$method $path returned HTTP $code: $(jq -r '.message // empty' "$resp" 2>/dev/null | head -c 300)"
    rm -f "$resp"
    return 1
  fi
  cat "$resp"
  rm -f "$resp"
}

installation="$(call GET "/repos/$REPOSITORY/installation")" ||
  die "the Agent App (APP_ID $APP_ID) is not installed on $REPOSITORY, or the key does not match the App"
installation_id="$(jq -r '.id' <<<"$installation")"
slug="$(jq -r '.app_slug' <<<"$installation")"
[[ "$installation_id" =~ ^[0-9]+$ && -n "$slug" && "$slug" != null ]] || die "unexpected installation response"

request="$(jq -cn --argjson r "$repos_json" --argjson p "$perms_json" '{repositories: $r, permissions: $p}')"
response="$(call POST "/app/installations/$installation_id/access_tokens" "$request")" ||
  die "could not create a token for $(jq -r 'join(",")' <<<"$repos_json") in ${REPOSITORY%%/*} with $perms_json"
token="$(jq -r '.token // empty' <<<"$response")"
[[ -n "$token" ]] || die "the token response has no token"
echo "::add-mask::$token"

{
  echo "token=$token"
  echo "app-slug=$slug"
  echo "installation-id=$installation_id"
  echo "expires-at=$(jq -r '.expires_at // empty' <<<"$response")"
} >>"$GITHUB_OUTPUT"
log "Minted a token for $slug on $(jq -r 'join(", ")' <<<"$repos_json") with $perms_json"
