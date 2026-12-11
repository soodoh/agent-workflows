#!/usr/bin/env bash
# Prepare a consumer repo for the agent workflows. Safe to re-run.
#
# Usage:
#   scripts/bootstrap-repo.sh OWNER/REPO [options]
#
# Options:
#   --agent-app-id ID      set vars.AGENT_APP_ID (default: the agent App's ID)
#   --bot-login LOGIN      set vars.AGENT_BOT_LOGIN (default: soodoh-agent[bot])
#   --proxy-url URL        set vars.AGENT_PROXY_BASE_URL (default: https://llm.ts.diloreto.com:9443)
#   --ts-client-id ID      set vars.TS_OAUTH_CLIENT_ID (default: the shared federated identity)
#   --ts-audience AUD      set vars.TS_AUDIENCE (default: the shared identity's audience; pass "" for an OAuth client)
#   --setup-command CMD    set vars.AGENT_SETUP_COMMAND (optional; default is bun install --frozen-lockfile)
#   --ruleset              also update the repo's "Default" ruleset (see below)
#   --dry-run              print what would change without writing
#
# What it does:
#   1. Creates the labels the automation uses, leaving existing labels untouched.
#   2. Creates the `agents` environment if missing, and makes sure its
#      deployment-branch policy allows `main`. An existing environment is kept.
#   3. Sets the non-secret repo variables given as options.
#   4. Turns on "Allow auto-merge", which agent PRs rely on.
#   5. Prints the secrets to add to the `agents` environment (it never sets them).
#   6. With --ruleset: in the ruleset named "Default", adds the `agent-review`
#      required check (pinned to the Agent App) next to the existing checks,
#      and makes the required checks strict (branches must be up to date with
#      the base before merging). Adds a pull_request rule (0 approvals,
#      code-owner review, dismiss stale reviews) if there is none; otherwise
#      turns on code-owner review and stale-review dismissal in each existing
#      pull_request rule and keeps every other setting in it. Keeps the other
#      rules and the bypass actors as they are.
set -euo pipefail

usage() { sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'; }

repo=""
# Shared by every consumer repo: one App, one proxy, and one Tailscale federated
# identity (subject repo:soodoh@18269267/*:environment:agents). None of these is secret.
app_id="6129794"
bot_login="soodoh-agent[bot]"
proxy_url="https://llm.ts.diloreto.com:9443"
ts_client_id="TBzDuyZxAb11CNTRL-kSnWwsVGrP11CNTRL"
ts_audience="api.tailscale.com/TBzDuyZxAb11CNTRL-kSnWwsVGrP11CNTRL"
setup_command=""
do_ruleset=0 dry_run=0
while (($#)); do
  case "$1" in
    --agent-app-id) app_id="$2"; shift 2 ;;
    --proxy-url) proxy_url="$2"; shift 2 ;;
    --bot-login) bot_login="$2"; shift 2 ;;
    --ts-client-id) ts_client_id="$2"; shift 2 ;;
    --ts-audience) ts_audience="$2"; shift 2 ;;
    --setup-command) setup_command="$2"; shift 2 ;;
    --ruleset) do_ruleset=1; shift ;;
    --dry-run) dry_run=1; shift ;;
    -h | --help) usage; exit 0 ;;
    -*) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
    *)
      [[ -z "$repo" ]] || { echo "only one repo, please" >&2; exit 2; }
      repo="$1"
      shift
      ;;
  esac
done
[[ "$repo" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]] || { usage >&2; exit 2; }
[[ -z "$app_id" || "$app_id" =~ ^[0-9]+$ ]] || { echo "--agent-app-id must be numeric" >&2; exit 2; }

say() { printf '%s\n' "$*"; }
run() {
  if ((dry_run)); then
    say "  [dry-run] $*"
  else
    "$@"
  fi
}

gh repo view "$repo" --json nameWithOwner >/dev/null

# 1. Labels ---------------------------------------------------------------
say "Labels"
labels=(
  "agent-working|5319e7|An agent is working on this issue"
  "agent-waiting|fbca04|An agent asked the owner a question and stopped"
  "retro|c5def5|Filed by the agent retro"
  "tier:strong|0e8a16|Implement and fix with the strong model tier"
  "needs-triage|ededed|Maintainer needs to evaluate"
  "needs-info|d876e3|Waiting on the reporter"
  "ready-for-agent|0e8a16|Fully specified; an AFK agent can take it"
  "ready-for-human|1d76db|Needs a human"
  "bug|d73a4a|Something is broken"
)
for entry in "${labels[@]}"; do
  IFS='|' read -r name color desc <<<"$entry"
  encoded="$(jq -rn --arg n "$name" '$n | @uri')"
  if gh api "repos/$repo/labels/$encoded" --silent 2>/dev/null; then
    say "  keep   $name"
  else
    say "  create $name"
    run gh label create "$name" -R "$repo" --color "$color" --description "$desc"
  fi
done

# 2. Environment ----------------------------------------------------------
say "Environment: agents"
env_exists=0
if gh api "repos/$repo/environments/agents" --silent 2>/dev/null; then
  env_exists=1
  say "  exists; keeping its settings"
else
  say "  create with a custom deployment-branch policy"
  run gh api -X PUT "repos/$repo/environments/agents" --silent --input - <<'EOF'
{"deployment_branch_policy": {"protected_branches": false, "custom_branch_policies": true}}
EOF
fi
if ((dry_run && !env_exists)); then
  policy_kind=new
else
  policy_kind="$(gh api "repos/$repo/environments/agents" --jq '
    if .deployment_branch_policy == null then "none"
    elif .deployment_branch_policy.custom_branch_policies then "custom"
    else "protected" end')"
fi
case "$policy_kind" in
  new) say "  add branch policy 'main'" ;;
  custom)
    main_policy="$(gh api "repos/$repo/environments/agents/deployment-branch-policies" \
      --jq '.branch_policies[] | select(.name == "main" and (.type // "branch") == "branch") | .id')"
    if [[ -n "$main_policy" ]]; then
      say "  branch policy 'main' present"
    else
      say "  add branch policy 'main'"
      run gh api -X POST "repos/$repo/environments/agents/deployment-branch-policies" \
        -f name=main -f type=branch --silent
    fi
    others="$(gh api "repos/$repo/environments/agents/deployment-branch-policies" \
      --jq '[.branch_policies[] | select(.name != "main") | "\(.type // "branch"):\(.name)"] | join(", ")')"
    [[ -z "$others" ]] || say "  WARNING: other policies also allow: $others"
    ;;
  none) say "  WARNING: the environment allows every branch. Set a custom policy that allows only main." ;;
  protected) say "  WARNING: the environment allows protected branches. Prefer a custom policy that allows only main." ;;
esac

# 3. Variables ------------------------------------------------------------
say "Repo variables"
set_var() {
  local name="$1" value="$2"
  if [[ -z "$value" ]]; then
    if gh variable get "$name" -R "$repo" >/dev/null 2>&1; then
      say "  keep   $name"
    else
      say "  unset  $name (pass its option to set it)"
    fi
    return
  fi
  say "  set    $name"
  run gh variable set "$name" -R "$repo" --body "$value"
}
set_var AGENT_APP_ID "$app_id"
set_var AGENT_BOT_LOGIN "$bot_login"
set_var AGENT_PROXY_BASE_URL "$proxy_url"
set_var TS_OAUTH_CLIENT_ID "$ts_client_id"
set_var TS_AUDIENCE "$ts_audience"
set_var AGENT_SETUP_COMMAND "$setup_command"

# 4. Auto-merge -----------------------------------------------------------
say "Repo settings"
if [[ "$(gh api "repos/$repo" --jq .allow_auto_merge)" == "true" ]]; then
  say "  auto-merge already allowed"
else
  say "  allow auto-merge"
  run gh api -X PATCH "repos/$repo" -F allow_auto_merge=true --silent
fi

# 4a. OIDC subject --------------------------------------------------------
# The shared Tailscale identity matches repo:soodoh@18269267/*:environment:agents,
# GitHub's immutable subject format (owner and repo IDs), so a renamed or
# reclaimed login can't match it.
say "OIDC subject"
if [[ "$(gh api "repos/$repo/actions/oidc/customization/sub" --jq .use_immutable_subject)" == "true" ]]; then
  say "  immutable subject already on"
else
  say "  turn on the immutable subject"
  run gh api -X PUT "repos/$repo/actions/oidc/customization/sub" --input - --silent \
    <<<'{"use_default":true,"use_immutable_subject":true}'
fi

# 4b. Actions event policy -------------------------------------------------
# GitHub blocks pull_request_target on public repos unless an Actions policy
# allows it. The review needs it, so allow it for agents.yml only; the policy's
# event list is an allow-list, so it names every event agents.yml uses. Other
# workflows keep GitHub's default.
say "Actions event policy"
policy_name="Agents workflow events"
api_version="X-GitHub-Api-Version: 2026-03-10"
policy_body="$(jq -n --arg name "$policy_name" '{
  name: $name, enforcement: "active",
  conditions: {workflow_path: {include: [".github/workflows/agents.yml"], exclude: []}},
  rules: [{type: "restrict_action_events", parameters: {allowed_events:
    ["issues", "issue_comment", "pull_request_target", "pull_request_review",
     "pull_request_review_comment", "workflow_run", "workflow_dispatch", "schedule"]}}]
}')"
policy_id="$(gh api -H "$api_version" "repos/$repo/actions/policies" 2>/dev/null |
  jq -r --arg n "$policy_name" '.policies[]? | select(.name == $n) | .id' || true)"
if [[ -n "$policy_id" ]]; then
  say "  update policy $policy_id"
  run gh api -H "$api_version" -X PUT "repos/$repo/actions/policies/$policy_id" --input - --silent <<<"$policy_body"
else
  say "  create policy '$policy_name'"
  run gh api -H "$api_version" -X POST "repos/$repo/actions/policies" --input - --silent <<<"$policy_body"
fi

# 5. Secrets --------------------------------------------------------------
say "Secrets to add to the 'agents' environment (not set by this script):"
say "  AGENT_APP_PRIVATE_KEY   PEM private key of the agent App"
say "  AGENT_PROXY_API_KEY     CLIProxyAPI key for the LLM proxy"
say "  TS_OAUTH_SECRET         Tailscale OAuth client secret (only without TS_AUDIENCE)"
say "  e.g. gh secret set AGENT_PROXY_API_KEY -R $repo --env agents"
existing="$(gh secret list -R "$repo" --env agents --json name --jq '[.[].name] | join(", ")' 2>/dev/null || true)"
say "  currently set: ${existing:-none}"

# 6. Ruleset --------------------------------------------------------------
if ((do_ruleset)); then
  say "Ruleset: Default"
  if [[ -z "$app_id" ]]; then
    app_id="$(gh variable get AGENT_APP_ID -R "$repo" 2>/dev/null || true)"
  fi
  [[ "$app_id" =~ ^[0-9]+$ ]] || { echo "--ruleset needs --agent-app-id or vars.AGENT_APP_ID" >&2; exit 1; }
  id="$(gh api "repos/$repo/rulesets" --jq '.[] | select(.name == "Default") | .id' | head -n 1)"
  [[ -n "$id" ]] || { echo "no ruleset named Default in $repo" >&2; exit 1; }
  current="$(gh api "repos/$repo/rulesets/$id")"
  updated="$(jq --argjson app "$app_id" '
    def pr_rule: {
      type: "pull_request",
      parameters: {
        required_approving_review_count: 0,
        require_code_owner_review: true,
        dismiss_stale_reviews_on_push: true,
        require_last_push_approval: false,
        required_review_thread_resolution: false,
        allowed_merge_methods: ["merge", "squash", "rebase"]
      }
    };
    def agent_check: {context: "agent-review", integration_id: $app};
    {
      name, target, enforcement, conditions,
      bypass_actors: (.bypass_actors // []),
      rules: (
        (.rules // [])
        | (if any(.[]; .type == "required_status_checks") then . else . + [{
            type: "required_status_checks",
            parameters: {strict_required_status_checks_policy: true, required_status_checks: []}
          }] end)
        | map(if .type == "required_status_checks" then
            .parameters.required_status_checks =
              ((.parameters.required_status_checks // [])
               | map(select(.context != "agent-review")) + [agent_check])
            # Strict: a PR must be up to date with its base before it merges,
            # so checks that passed against an older base cannot merge it.
            | .parameters.strict_required_status_checks_policy = true
          else . end)
        | (if any(.[]; .type == "deletion") then . else . + [{type: "deletion"}] end)
        | (if any(.[]; .type == "non_fast_forward") then . else . + [{type: "non_fast_forward"}] end)
        | (if any(.[]; .type == "pull_request") then
            map(if .type == "pull_request" then
                  .parameters += {require_code_owner_review: true, dismiss_stale_reviews_on_push: true}
                else . end)
          else . + [pr_rule] end)
      )
    }' <<<"$current")"
  diff <(jq -S . <<<"$current" | jq -S '{name, target, enforcement, conditions, bypass_actors, rules}') \
    <(jq -S . <<<"$updated") | sed 's/^/  /' || true
  if ((dry_run)); then
    say "  [dry-run] PUT repos/$repo/rulesets/$id"
  else
    gh api -X PUT "repos/$repo/rulesets/$id" --input - --silent <<<"$updated"
    say "  updated ruleset $id"
  fi
fi

say "Done. Add .github/CODEOWNERS with '.github/ @soodoh' so workflow changes need the owner's review."
