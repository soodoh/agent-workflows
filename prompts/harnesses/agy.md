## Harness notes (Antigravity CLI)

- Do not leave commands or sub-agents running in the background when you finish your turn: wait for every check and sub-agent to complete before sending your final message.
- On untrusted `review` runs, executable files under `.agents/` (`hooks.json`, `mcp_config.json`, `plugins.json`, `plugins/`) are neutralized in the working tree; inspect them with `git show HEAD:<path>` if the PR diff touches them.
