#!/usr/bin/env bash
# Resolve the active Route (Harness, Provider, Gateway, Model, Effort) for a
# Model Tier from the single central catalog (config/catalog.json).
#
# Evaluates EVERY enabled model candidate for the requested Model Tier:
#   1. Disqualifies any candidate whose Provider is unavailable, signed out,
#      stale, or over its configured usage/spend cap in the optional ai-usage
#      snapshot (default: anthropic >= 90%, antigravity >= $90 weekly spend or
#      >= 90% quota; fails closed when a snapshot source is configured and
#      unreadable or stale).
#   2. Disqualifies any candidate whose Gateway endpoint (/v1/models for
#      anthropic, /v1beta/models for gemini) is unreachable or does not list
#      its model.
#   3. Selects evenly (uniformly) among all remaining eligible candidates so
#      every available model for the tier shares the load equally.
#
# Prints key=value lines (and writes them to GITHUB_OUTPUT):
#   route, harness, provider, gateway, tier, model, gateway_model, effort,
#   available_models (compact JSON array), route_candidates_checked,
#   route_candidates_eligible
#
# Exits 0 when an eligible candidate is selected, non-zero if configuration is
# invalid or every candidate is disqualified.
#
# Environment:
#   STAGE                     Workflow stage name (for logs/summary only)
#   TIER                      Model Tier: standard or strong (default: standard)
#   CATALOG_FILE              Path to catalog.json (default: ../config/catalog.json)
#   HARNESS_OVERRIDE          Optional smoke-test filter (e.g. claude or agy)
#   AGENT_PROXY_BASE_URL      Gateway base URL (for live /v1/models & /v1beta/models)
#   AGENT_PROXY_API_KEY       Gateway API key (optional in offline tests)
#   AGENT_USAGE_STATUS_URL    Optional read-only ai-usage snapshot URL
#   USAGE_STATUS_FILE         Offline/fixture path to ai-usage snapshot JSON
#   MODELS_V1_FILE            Offline/fixture path to /v1/models JSON
#   MODELS_V1BETA_FILE        Offline/fixture path to /v1beta/models JSON
#   SKIP_GATEWAY_CHECK        Set to 1 to skip live gateway model checks (tests)
#   SELECTION_SEED            Optional non-negative integer seed for deterministic
#                             uniform selection in tests (default: random)
#   NOW_EPOCH                 Override current unix epoch seconds (tests)
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
catalog="${CATALOG_FILE:-$script_dir/../config/catalog.json}"
[[ -r "$catalog" ]] || die "catalog file is missing or unreadable: $catalog"
jq -e 'type == "object"' "$catalog" >/dev/null 2>&1 || die "catalog file is not valid JSON: $catalog"

stage="${STAGE:-}"
tier="${TIER:-standard}"
case "$tier" in
  standard | strong) ;;
  *) die "unknown model tier '$tier' (expected standard or strong)" ;;
esac

harness_override="${HARNESS_OVERRIDE:-}"

# Helper: curl a JSON endpoint without putting the API key on argv.
fetch_json() {
  local url="$1" key="$2" out="$3" extra_hdr="${4:-}" code=000 attempt
  for attempt in 1 2 3; do
    code="$(curl -q -sS -o "$out" -w '%{http_code}' --max-time 15 -K - <<EOF || true
url = "$url"
header = "Authorization: Bearer $key"
header = "x-api-key: $key"
header = "x-goog-api-key: $key"
header = "Accept: application/json"
${extra_hdr:+header = "$extra_hdr"}
EOF
    )"
    [[ "$code" == "200" ]] && return 0
    if [[ "$code" == "401" || "$code" == "403" || "$code" == "404" ]]; then
      log "GET $url returned HTTP $code"
      return 1
    fi
    ((attempt < 3)) && sleep 2
  done
  log "GET $url failed with HTTP $code"
  return 1
}

# Expand all enabled routes into flat (route, harness, provider, gateway, protocol,
# model, gateway_model, effort, available_models) candidate records for TIER.
candidates_json="$(jq -c \
  --arg tier "$tier" \
  --arg want_h "$harness_override" '
  . as $c
  | ($c.enabled_routes // ($c.routes | keys)) as $route_ids
  | [
      $route_ids[] as $rid
      | ($c.routes[$rid] // null) as $r
      | if $r == null then
          {route: $rid, invalid: "unknown route in catalog"}
        else
          ($r.harness // "") as $h
          | ($r.provider // "") as $p
          | ($r.gateway // $c.default_gateway // "cliproxyapi") as $g
          | ($c.harnesses[$h].protocol // "") as $proto
          | select($want_h == "" or $h == $want_h)
          | ($r.tiers[$tier] // null) as $t
          | (if ($t | type) == "array" then $t
             elif ($t | type) == "object" then [$t]
             else [] end) as $entries
          | if ($entries | length) == 0 then
              {route: $rid, harness: $h, provider: $p, invalid: ("no model configured for tier " + $tier)}
            else
              $entries[]
              | {
                  route: $rid,
                  harness: $h,
                  provider: $p,
                  gateway: $g,
                  protocol: $proto,
                  model: (.model // ""),
                  gateway_model: (.gateway_model // .model // ""),
                  effort: (.effort // "high"),
                  available_models: ((($r.available_models // []) + [(.model // "")]) | map(select(length > 0)) | unique),
                  allowlist: ($r.available_models // null)
                }
            end
        end
    ]
' "$catalog")"

candidate_count="$(jq -r 'length' <<<"$candidates_json")"
((candidate_count > 0)) || die "no enabled model candidates in $catalog for tier '$tier' (harness override: '${harness_override:-none}')"

tmp_dir="$(mktemp -d)"
trap 'rm -rf "$tmp_dir"' EXIT

# Load usage snapshot if configured (env AGENT_USAGE_STATUS_URL or USAGE_STATUS_FILE).
usage_url="${AGENT_USAGE_STATUS_URL:-}"
usage_file="${USAGE_STATUS_FILE:-}"
usage_configured=0
usage_ok=0
usage_json=""
usage_error=""

if [[ -n "$usage_file" || -n "$usage_url" ]]; then
  usage_configured=1
  if [[ -n "$usage_file" ]]; then
    if [[ -r "$usage_file" ]] && jq -e 'type == "object"' "$usage_file" >/dev/null 2>&1; then
      usage_json="$(cat "$usage_file")"
      usage_ok=1
    else
      usage_error="usage status file unreadable or invalid JSON: $usage_file"
    fi
  else
    proxy_key="${AGENT_PROXY_API_KEY:-}"
    if [[ -z "$proxy_key" ]]; then
      usage_error="AGENT_PROXY_API_KEY is required to fetch $usage_url"
    elif fetch_json "$usage_url" "$proxy_key" "$tmp_dir/usage.json"; then
      if jq -e 'type == "object"' "$tmp_dir/usage.json" >/dev/null 2>&1; then
        usage_json="$(cat "$tmp_dir/usage.json")"
        usage_ok=1
      else
        usage_error="usage status endpoint returned invalid JSON"
      fi
    else
      usage_error="could not fetch usage status from $usage_url"
    fi
  fi
fi

now_epoch="${NOW_EPOCH:-$(date +%s)}"
max_age="$(jq -r '.max_usage_age_seconds // 1800' "$catalog")"

models_v1_ready=0
models_v1_ok=0
models_v1_file="${MODELS_V1_FILE:-}"
models_v1beta_ready=0
models_v1beta_ok=0
models_v1beta_file="${MODELS_V1BETA_FILE:-}"

ensure_models() {
  local protocol="$1" base="${AGENT_PROXY_BASE_URL:-}" key="${AGENT_PROXY_API_KEY:-}"
  base="${base%/}"
  if [[ "${SKIP_GATEWAY_CHECK:-}" == "1" ]]; then
    return 0
  fi
  if [[ "$protocol" == "gemini" ]]; then
    if ((models_v1beta_ready)); then
      return $((models_v1beta_ok == 1 ? 0 : 1))
    fi
    models_v1beta_ready=1
    if [[ -n "$models_v1beta_file" ]]; then
      if [[ -r "$models_v1beta_file" ]] && jq -e 'type == "object"' "$models_v1beta_file" >/dev/null 2>&1; then
        cp "$models_v1beta_file" "$tmp_dir/models_v1beta.json"
        models_v1beta_ok=1
        return 0
      fi
      return 1
    fi
    [[ -n "$base" && -n "$key" ]] || return 1
    if fetch_json "$base/v1beta/models" "$key" "$tmp_dir/models_v1beta.json" &&
      jq -e 'type == "object"' "$tmp_dir/models_v1beta.json" >/dev/null 2>&1; then
      models_v1beta_ok=1
      return 0
    fi
    return 1
  else
    if ((models_v1_ready)); then
      return $((models_v1_ok == 1 ? 0 : 1))
    fi
    models_v1_ready=1
    if [[ -n "$models_v1_file" ]]; then
      if [[ -r "$models_v1_file" ]] && jq -e 'type == "object"' "$models_v1_file" >/dev/null 2>&1; then
        cp "$models_v1_file" "$tmp_dir/models_v1.json"
        models_v1_ok=1
        return 0
      fi
      return 1
    fi
    [[ -n "$base" && -n "$key" ]] || return 1
    if fetch_json "$base/v1/models" "$key" "$tmp_dir/models_v1.json" "anthropic-version: 2023-06-01" &&
      jq -e 'type == "object"' "$tmp_dir/models_v1.json" >/dev/null 2>&1; then
      models_v1_ok=1
      return 0
    fi
    return 1
  fi
}

gateway_has_model() {
  local protocol="$1" model_id="$2"
  if [[ "${SKIP_GATEWAY_CHECK:-}" == "1" ]]; then
    return 0
  fi
  if [[ "$protocol" == "gemini" ]]; then
    jq -e --arg m "$model_id" '
      any(.models[]?; (.name == $m) or (.name == ("models/" + $m)))
      or any(.data[]?; .id == $m)
    ' "$tmp_dir/models_v1beta.json" >/dev/null 2>&1
  else
    jq -e --arg m "$model_id" 'any(.data[]?; .id == $m)' "$tmp_dir/models_v1.json" >/dev/null 2>&1
  fi
}

check_provider_budget() {
  local provider="$1" model_id="$2" max_pct="$3" max_usd="$4"
  local budgeted=0
  [[ -n "$max_pct" || -n "$max_usd" ]] && budgeted=1
  if ((usage_configured == 0)); then
    return 0
  fi
  if ((usage_ok == 0)); then
    if ((budgeted)); then
      printf 'usage status unavailable (%s); failing closed for budgeted provider %s' "$usage_error" "$provider"
      return 1
    fi
    return 0
  fi

  local verdict
  verdict="$(jq -r \
    --arg provider "$provider" \
    --arg model "$model_id" \
    --arg max_pct "$max_pct" \
    --arg max_usd "$max_usd" \
    --argjson now_ms "$((now_epoch * 1000))" \
    --argjson max_age_ms "$((max_age * 1000))" '
    def num_or_null(s): if s == "" then null else (s | tonumber) end;
    (num_or_null($max_pct)) as $pct_cap
    | (num_or_null($max_usd)) as $usd_cap
    | ($model | ascii_downcase) as $ml
    | (.generatedAt // null) as $gen
    | if ($gen | type) != "number" then
        "REJECT:usage snapshot missing generatedAt timestamp"
      elif ($now_ms - $gen) > $max_age_ms then
        "REJECT:usage snapshot is stale (" + (((($now_ms - $gen) / 1000) | floor) | tostring) + "s old > " + (($max_age_ms / 1000) | tostring) + "s)"
      else
        ((.providers // []) | map(select(.id == $provider)) | first // null) as $p
        | if $p == null then
            "REJECT:provider " + $provider + " not present in usage snapshot"
          elif ($p.stale // false) == true then
            "REJECT:provider " + $provider + " usage data is stale"
          elif ($p.auth // "") != "ok" then
            "REJECT:provider " + $provider + " auth status is " + ($p.auth // "unknown")
          else
            (if ($p.accounts | type) == "array" and ($p.accounts | length) > 0 then
              $p.accounts
             else
              [{
                id: "default",
                windows: (if ($p.usedPercent | type) == "number" then [{id: "primary", label: "Primary", usedPercent: $p.usedPercent, scoped: false}] else ($p.windows // []) end),
                balance: ($p.balance // null)
              }]
             end) as $accts
            | def window_applies(w):
                if (w.scoped // false) == false then true
                else
                  ((w.label // w.id // "") | ascii_downcase) as $wl
                  | ((($wl | contains("opus")) and ($ml | contains("opus")))
                     or (($wl | contains("sonnet")) and ($ml | contains("sonnet")))
                     or (($wl | contains("haiku")) and ($ml | contains("haiku")))
                     or (($wl | contains("neon")) and ($ml | contains("neon")))
                     or (($wl | contains("carbon")) and ($ml | contains("carbon"))))
                end;
              def window_active(w):
                if (w.resetAt | type) == "number" and w.resetAt <= $now_ms then false else true end;
              def acct_reason(a):
                if (a.signIn // false) == true then "account " + (a.id // "?") + " requires sign-in"
                elif ((a.problem // "") != "") then "account " + (a.id // "?") + " problem: " + a.problem
                else
                  ([ (a.windows // [])[]
                     | select(window_active(.) and window_applies(.))
                     | select(($pct_cap != null) and ((.usedPercent | type) == "number") and (.usedPercent >= $pct_cap))
                     | ((.label // .id // "window") + " at " + (.usedPercent | tostring) + "% >= " + ($pct_cap | tostring) + "%")
                   ]
                   + (if ($usd_cap != null) and ((a.balance.spentUsd | type) == "number") and (a.balance.spentUsd >= $usd_cap) then
                        ["spend $" + (a.balance.spentUsd | tostring) + " >= $" + ($usd_cap | tostring)]
                      else [] end)) as $hits
                  | if ($hits | length) > 0 then ($hits | join(", ")) else "" end
                end;
              ([ $accts[] | acct_reason(.) ]) as $reasons
              | if any($reasons[]; . == "") then "OK"
                else "REJECT:" + ($reasons | join("; "))
                end
          end
      end
  ' <<<"$usage_json")"

  if [[ "$verdict" == "OK" ]]; then
    return 0
  fi
  printf '%s' "${verdict#REJECT:}"
  return 1
}

# Pick an unbiased uniform integer in [0, count - 1].
pick_index() {
  local count="$1" seed="${SELECTION_SEED:-}"
  if [[ -n "$seed" ]]; then
    [[ "$seed" =~ ^[0-9]+$ ]] || die "SELECTION_SEED must be a non-negative integer (got '$seed')"
    printf '%d' "$((seed % count))"
    return
  fi
  local rnd=""
  if [[ -r /dev/urandom ]] && command -v od >/dev/null 2>&1; then
    rnd="$(od -An -N4 -tu4 /dev/urandom | tr -d '[:space:]')"
  fi
  if [[ ! "$rnd" =~ ^[0-9]+$ ]]; then
    rnd="$((RANDOM * 32768 + RANDOM))"
  fi
  printf '%d' "$((rnd % count))"
}

checked=0
eligible=()
disqualifications=()

while IFS= read -r cand; do
  [[ -n "$cand" ]] || continue
  checked=$((checked + 1))

  invalid="$(jq -r '.invalid // ""' <<<"$cand")"
  route_id="$(jq -r '.route // ""' <<<"$cand")"
  if [[ -n "$invalid" ]]; then
    disqualifications+=("$route_id: $invalid")
    continue
  fi

  harness="$(jq -r '.harness // ""' <<<"$cand")"
  provider="$(jq -r '.provider // ""' <<<"$cand")"
  protocol="$(jq -r '.protocol // ""' <<<"$cand")"
  model="$(jq -r '.model // ""' <<<"$cand")"
  gateway_model="$(jq -r '.gateway_model // ""' <<<"$cand")"

  if [[ -z "$harness" || -z "$provider" || -z "$protocol" || -z "$model" ]]; then
    disqualifications+=("$route_id: incomplete catalog definition")
    continue
  fi

  if jq -e '.allowlist != null and ((.allowlist | index(.model)) == null)' <<<"$cand" >/dev/null 2>&1; then
    disqualifications+=("$route_id ($model): model is not in available_models")
    continue
  fi

  max_pct="$(jq -r --arg p "$provider" '.providers[$p].max_percent // ""' "$catalog")"
  max_usd="$(jq -r --arg p "$provider" '.providers[$p].max_usd // ""' "$catalog")"
  if ! reason="$(check_provider_budget "$provider" "$gateway_model" "$max_pct" "$max_usd")"; then
    log "Disqualified $route_id ($model): $reason"
    disqualifications+=("$route_id ($model): $reason")
    continue
  fi

  if ! ensure_models "$protocol"; then
    reason="gateway $protocol models endpoint unreachable"
    log "Disqualified $route_id ($model): $reason"
    disqualifications+=("$route_id ($model): $reason")
    continue
  fi
  if ! gateway_has_model "$protocol" "$gateway_model"; then
    reason="gateway does not list model '$gateway_model' on $protocol endpoint"
    log "Disqualified $route_id ($model): $reason"
    disqualifications+=("$route_id ($model): $reason")
    continue
  fi

  eligible+=("$cand")
done < <(jq -c '.[]' <<<"$candidates_json")

eligible_count="${#eligible[@]}"
if ((eligible_count == 0)); then
  summary "## Route resolution failed"
  summary ""
  summary "No eligible model found for stage \`${stage:-default}\` (tier \`$tier\`). Disqualified candidates:"
  for item in "${disqualifications[@]}"; do
    summary "- \`$item\`"
  done
  msg="$(printf '%s; ' "${disqualifications[@]}")"
  die "No eligible model found for tier '$tier': ${msg%; }"
fi

idx="$(pick_index "$eligible_count")"
chosen="${eligible[$idx]}"

route_id="$(jq -r '.route' <<<"$chosen")"
harness="$(jq -r '.harness' <<<"$chosen")"
provider="$(jq -r '.provider' <<<"$chosen")"
gateway="$(jq -r '.gateway' <<<"$chosen")"
model="$(jq -r '.model' <<<"$chosen")"
gateway_model="$(jq -r '.gateway_model' <<<"$chosen")"
effort="$(jq -r '.effort' <<<"$chosen")"
avail_models="$(jq -c '.available_models' <<<"$chosen")"

out route "$route_id"
out harness "$harness"
out provider "$provider"
out gateway "$gateway"
out tier "$tier"
out model "$model"
out gateway_model "$gateway_model"
out effort "$effort"
out available_models "$avail_models"
out route_candidates_checked "$checked"
out route_candidates_eligible "$eligible_count"
log "Selected $route_id ($model, effort=$effort) evenly from $eligible_count eligible candidate(s) (tier=$tier)"

if ((${#disqualifications[@]} > 0)); then
  summary "Route selected: \`$route_id\` (\`$model\`, tier \`$tier\`, from $eligible_count eligible) after disqualifying:"
  for item in "${disqualifications[@]}"; do
    summary "- \`$item\`"
  done
fi
