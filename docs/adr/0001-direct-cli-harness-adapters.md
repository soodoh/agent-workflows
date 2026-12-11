# Run all harnesses directly via CLI adapters

We drop `anthropics/claude-code-action` and invoke every **Harness** (`claude`, `agy`, and future CLIs) directly through a single composite action (`.github/actions/agent-run`) backed by thin per-**Harness** adapter scripts (`scripts/harnesses/<harness>.sh`).

## Considered Options

- **Keep `anthropics/claude-code-action` for Claude and run other CLIs directly.** This would preserve existing Claude plumbing today, but split session execution, output normalization, structured output, and untrusted-review isolation across two divergent code paths.
- **Direct CLI adapters for every Harness (chosen).** `agent-setup` already owns App token minting, git identity, managed settings, skill linking, push hooks, root removal, and runner locking. Running `claude -p` and `agy -p` behind one uniform CLI adapter contract makes adding new harnesses straightforward and keeps output/summary normalization identical across every workflow stage.

## Consequences

- `agent-workflows` owns pinning and installing each **Harness** binary during `agent-setup` (before `drop-root.sh`, so the binary is root-owned and read-only during the session).
- Untrusted `review` isolation previously provided by `claude-code-action` (restoring `.claude/` from base) is owned explicitly by the adapters: `--setting-sources user --strict-mcp-config` for `claude`, and neutralizing executable `.agents/` hook, MCP, and plugin configs in the working tree for `agy`.
