# Claude Code and GitHub API behaviour

Claude Code and GitHub API behaviour this repo depends on. A fact is admitted only with either a quoted vendor-doc source with a URL, or live read-only data or a run, with an evidence link. Facts about GitHub Actions itself go in [actions-behaviour.md](actions-behaviour.md), which has its own, stricter admission rule. See the Verification section of [workflow.md](workflow.md) for when to check a claim.

## Claude Code skill precedence

**Fact.** When skills share a name, enterprise beats personal (`~/.claude/skills/`), and personal beats project (`.claude/skills/`). Plugin skills are namespaced (`/plugin:skill`), so they load alongside the others. The plugin clause comes from the #111 brief and is not in the quote below, which covers only the precedence order; treat it as unverified until quoted.

**Source.**
- The Claude Code skills docs, section "Resolve skills that share a name" (https://code.claude.com/docs/en/skills): *"Enterprise over personal, and personal over project. With `deploy` in both `~/.claude/skills/` and the project's `.claude/skills/`, `/deploy` runs the personal one."* Checked during triage of [#111](https://github.com/soodoh/agent-workflows/issues/111) on 2026-12-10.
- The [PR #73 re-review](https://github.com/soodoh/agent-workflows/pull/73#issuecomment-7574863597) cites the same section.

## `statusCheckRollup` keeps superseded runs

**Fact.** `gh pr view --json statusCheckRollup` lists every run of a check on the head SHA, including superseded ones. A rule over the rollup must judge only the latest run of each check.

**Source.**
- soodoh/openstudy#217 at SHA `24ac194`: "PR title" shows `CANCELLED` (started 04:16:08Z) next to `SUCCESS` (started 04:16:26Z). Read with `gh pr view 217 -R soodoh/openstudy --json statusCheckRollup` during triage of #111 on 2026-12-10.
- The [#80 run notes](https://github.com/soodoh/agent-workflows/issues/80#issuecomment-7574948025).
