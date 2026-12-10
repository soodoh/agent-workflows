#!/usr/bin/env bash
# Mint a single-use, ephemeral Tailscale auth key from an OAuth client, so the
# step that joins the tailnet needs no long-lived secret. Passing the OAuth
# secret to tailscale/github-action as `oauth-secret` would give its post step
# (logout, which runs after the session) the secret again, and a session can
# rewrite that cached post step. This runs in one `run:` step, so the secret is
# gone when the step ends, and the post step is left holding only a key that
# has already been used.
#
# Gets an API access token with the client-credentials grant
# (POST /api/v2/oauth/token), then creates an auth key
# (POST /api/v2/tailnet/-/keys) that is not reusable, ephemeral and
# preauthorized, carries TAGS, and expires after EXPIRY_SECONDS. The OAuth
# secret, the access token and the key are masked before anything else is
# written. The key goes to GITHUB_OUTPUT only: not stdout, GITHUB_ENV or a
# file, apart from a temp file removed when the step exits. The access token is
# never in argv, stdout or an output.
#
# Outputs: authkey, to GITHUB_OUTPUT only; no key=value lines on stdout.
# Exit codes: 0 on success; 1 when an input is bad or Tailscale refuses a
# request (the error names the HTTP status and Tailscale's message, never a
# credential).
#
# Environment:
#   TS_CLIENT_ID     OAuth client ID (vars.TS_OAUTH_CLIENT_ID)
#   TS_SECRET        OAuth client secret (secrets.TS_OAUTH_SECRET); needs the
#                    writable auth_keys scope and the tags
#   TAGS             tags for the node, comma-separated, e.g. tag:gha-agent
#   EXPIRY_SECONDS   lifetime of the key if unused (default 600: long enough for
#                    the action's `tailscale up` retries, short enough that an
#                    unused key is worthless soon after)
#   GITHUB_OUTPUT    step output file (required, so the key never reaches stdout)
#   TS_API_URL       API base (default https://api.tailscale.com)
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env TS_CLIENT_ID TS_SECRET TAGS GITHUB_OUTPUT
# Before the secret is echoed to ::add-mask:: below: a mask command covers one
# line, so a secret with a newline would leave its later lines in the log.
[[ "$TS_CLIENT_ID$TS_SECRET" != *$'\n'* ]] || die "a credential contains a newline"
api="${TS_API_URL:-https://api.tailscale.com}"
api="${api%/}"
expiry="${EXPIRY_SECONDS:-600}"
[[ "$expiry" =~ ^[0-9]+$ && "$expiry" -ge 60 ]] || die "EXPIRY_SECONDS must be a number of seconds, at least 60"

# Tags: "tag:a, tag:b" becomes ["tag:a","tag:b"].
tags_json="$(jq -cn --arg t "$TAGS" '$t | split(",") | map(gsub("^\\s+|\\s+$"; "")) | map(select(. != ""))')"
jq -e 'length > 0 and all(.[]; test("^tag:[A-Za-z0-9-]+$"))' <<<"$tags_json" >/dev/null ||
  die "TAGS must be a comma-separated list of tags like tag:gha-agent"

# The secret is already masked as an input; mask it here too in case the caller
# passed it another way.
echo "::add-mask::$TS_SECRET"

# curl_cfg_quote VALUE: quote VALUE for a double-quoted curl config string.
curl_cfg_quote() {
  local v="$1"
  [[ "$v" != *$'\n'* ]] || die "a credential contains a newline"
  v="${v//\\/\\\\}"
  printf '%s' "${v//\"/\\\"}"
}

# ts_post URL OUTFILE CONFIG_LINES: POST with the curl config lines CONFIG_LINES
# on stdin (so a credential is never in argv or the log), print the HTTP status.
# A curl failure prints no status or 000; neither is a 2xx. A POST is not
# retried: a second request could mint a second key.
ts_post() {
  local url="$1" outfile="$2" lines="$3"
  curl -q -sS -o "$outfile" -w '%{http_code}' --max-time 30 -X POST -K - <<EOF || true
url = "$url"
header = "Accept: application/json"
header = "User-Agent: agent-workflows"
$lines
EOF
}

# die_http STEP CODE FILE: report the HTTP status and Tailscale's message.
die_http() {
  local step="$1" code="$2" file="$3"
  die "$step failed with HTTP $code: $(jq -r '.message // .error_description // .error // empty' "$file" 2>/dev/null | tr -d '\r\n' | head -c 300)"
}

resp="$(mktemp)"
trap 'rm -f "$resp"' EXIT

# Quote each value on its own line, so a bad value stops the script here (a
# failure inside a substitution that is part of an argument would not).
id_q="$(curl_cfg_quote "$TS_CLIENT_ID")"
secret_q="$(curl_cfg_quote "$TS_SECRET")"
code="$(ts_post "$api/api/v2/oauth/token" "$resp" "data-urlencode = \"grant_type=client_credentials\"
data-urlencode = \"client_id=$id_q\"
data-urlencode = \"client_secret=$secret_q\"")"
[[ "$code" == 2* ]] || die_http "Getting a Tailscale API token from the OAuth client (are the client ID and secret right?)" "$code" "$resp"
access_token="$(jq -r '.access_token // empty' "$resp")"
[[ -n "$access_token" ]] || die "the Tailscale token response has no access_token"
echo "::add-mask::$access_token"

request="$(jq -cn --argjson tags "$tags_json" --argjson exp "$expiry" '{
  capabilities: {devices: {create: {reusable: false, ephemeral: true, preauthorized: true, tags: $tags}}},
  expirySeconds: $exp,
  description: "agent-workflows runner (single use)"
}')"
request_q="$(curl_cfg_quote "$request")"
token_q="$(curl_cfg_quote "$access_token")"
code="$(ts_post "$api/api/v2/tailnet/-/keys" "$resp" "header = \"Authorization: Bearer $token_q\"
header = \"Content-Type: application/json\"
data = \"$request_q\"")"
[[ "$code" == 2* ]] || die_http "Creating the Tailscale auth key (does the OAuth client have the writable auth_keys scope and own $TAGS?)" "$code" "$resp"
authkey="$(jq -r '.key // empty' "$resp")"
[[ -n "$authkey" ]] || die "the Tailscale key response has no key"
echo "::add-mask::$authkey"

echo "authkey=$authkey" >>"$GITHUB_OUTPUT"
log "Minted a single-use ephemeral Tailscale auth key for $(jq -r 'join(", ")' <<<"$tags_json"), valid for ${expiry}s if unused"
