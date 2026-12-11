## Harness notes (Claude Code)

- A Bash call with no `timeout` stops after 10 minutes, so give slow commands (full verify, e2e) an explicit `timeout` of up to `1800000` ms.
- Background tasks, `Workflow`, and `Monitor` are disabled; run every command and sub-agent in the foreground.
