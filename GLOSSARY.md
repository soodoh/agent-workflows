# agent-workflows

Reusable GitHub Actions workflows that run unattended coding agents across consumer repositories.

## Language

**Harness**:
The agent CLI runtime that executes a session (for example, `claude` or `agy`), including its invocation flags, settings, hooks, skill discovery, tool restrictions, and output format.
_Avoid_: Agent (when referring to the CLI tool), runtime, CLI tool

**Provider**:
An upstream model and quota/billing account pool (for example, `anthropic` or `antigravity`), with its own availability and usage or spend limits.
_Avoid_: Proxy, gateway, account

**Gateway**:
The API endpoint and transport layer that fronts one or more **Providers** (for example, `cliproxyapi` or a direct vendor API).
_Avoid_: Provider (when referring to the proxy or endpoint itself)

**Model Tier**:
A **Harness**-agnostic capability slot requested by a workflow stage or label (`standard` or `strong`) and resolved to a concrete model and reasoning effort for the selected **Route**.
_Avoid_: Model size, Opus/Sonnet/Haiku (when referring to stage intent rather than concrete model IDs)

**Route**:
A selectable `(Harness, Provider)` pairing in the catalog or repository configuration that maps each **Model Tier** to a concrete model and effort through a **Gateway**.
_Avoid_: Profile, preset, target
