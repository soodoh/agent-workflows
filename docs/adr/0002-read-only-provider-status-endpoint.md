# Read provider usage from a credential-free status endpoint

To enforce **Provider** usage and spend caps (such as stopping `anthropic` at 90% and enterprise `antigravity` at $90/week), `agent-workflows` reads a credential-free HTTP snapshot from `home-lab` (authenticated with `AGENT_PROXY_API_KEY` on port `9443`) using the `ai-usage` snapshot schema, rather than calling CLIProxyAPI's management API from GitHub Actions runners.

## Considered Options

- **Expose CLIProxyAPI management endpoints on port `9443` and give GitHub Actions `CLIPROXYAPI_MANAGEMENT_KEY`.** Rejected because `home-lab`'s security boundary deliberately bars `tag:gha-agent` runners from CLIProxyAPI's management API so a compromised runner can never inspect or extract upstream OAuth credentials, and it would add a new high-privilege secret across every consumer repo.
- **Client-side fallback on HTTP 429 only.** Rejected because it only reacts at 100% exhaustion and cannot stop early at configurable percentage or dollar caps.
- **Read-only status endpoint on `home-lab` using the `ai-usage` schema (chosen).** `home-lab` keeps `CLIPROXYAPI_MANAGEMENT_KEY` server-side and exposes only aggregated, credential-free account usage and spend. `agent-workflows` evaluates per-provider thresholds (`max_percent`, `max_usd`, staleness) locally in `scripts/resolve-route.sh`.

## Consequences

- `home-lab` needs two complementary updates before repos enable `agy` and budget-gated routing: allowing `PathPrefix('/v1beta/')` on port `9443` for Gemini-protocol harnesses (`agy`), and serving the read-only provider-status endpoint on port `9443` behind `AGENT_PROXY_API_KEY`.
- Repos without a configured status endpoint continue working using **Gateway** model-availability checks alone until the endpoint is deployed and enabled.
