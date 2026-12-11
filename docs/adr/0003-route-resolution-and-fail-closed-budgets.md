# Resolve routes evenly from central catalog with fail-closed budgets

Workflow gates (`scripts/gate.sh`) emit only a **Harness**-agnostic **Model Tier** (`standard` or `strong`). Concrete **Route** resolution (`harness`, `provider`, `model`, `effort`) is configured in one place—[`config/catalog.json`](../../config/catalog.json) in `agent-workflows`—and runs inside `agent-setup` (`scripts/resolve-route.sh`) after joining the tailnet and before installing any **Harness**. All eligible models for the requested tier are considered equally and selected uniformly at random, failing closed whenever usage data for a budgeted **Provider** is missing, stale, or over cap.

## Considered Options

- **Per-repo harness/route configuration (`vars.AGENT_CONFIG`, `vars.AGENT_HARNESS`) with a priority fallback list (`claude` first, then `agy`).** Rejected because harness and provider selection belongs in one central place across all consumer repos, and a fixed priority order drains one subscription completely before touching the other instead of balancing load across every available model for the tier.
- **Resolve in `gate.sh`.** Rejected because `gate` runs with `GITHUB_TOKEN` and no secrets or Tailscale access, so it cannot query the **Gateway** or provider-status endpoint.
- **Fail open when the usage-status endpoint is unreachable or stale.** Rejected because a broken or stalled collector would silently allow unattended runs to exceed hard weekly dollar caps (such as the $90 enterprise Antigravity limit).
- **Single central catalog + uniform selection across all eligible models (chosen).** `config/catalog.json` is the sole source of truth for enabled **Routes**, **Providers**, caps, and tier models. `scripts/resolve-route.sh` disqualifies any candidate whose **Provider** is unavailable/over-cap or whose **Gateway** endpoint does not serve its model, then picks uniformly across all remaining eligible candidates. If every candidate is disqualified, `agent-setup` fails cleanly so existing setup-failure handling preserves `ready-for-agent`, avoids burning no-PR or fix-attempt budgets, and posts a `cancelled` review check rather than merging unreviewed.

## Consequences

- Consumer repositories require zero harness/provider configuration variables (`AGENT_CONFIG` / `AGENT_HARNESS` are not used); changing enabled harnesses, models, or caps in `config/catalog.json` updates every consumer repo at once.
- When `home-lab`'s port `9443` does not yet serve `/v1beta/`, `agy:antigravity` is automatically disqualified during gateway model discovery and runs continue on `claude:anthropic` without breaking existing consumers; as soon as `/v1beta/` is enabled on `9443`, both routes automatically share load evenly.
- Existing `model:opus` labels remain accepted by `gate.sh` as a backwards-compatible alias for `tier:strong` so in-flight issues across consumer repos need no migration.
