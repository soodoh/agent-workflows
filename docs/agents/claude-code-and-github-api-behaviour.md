# Claude Code and GitHub API behaviour

Claude Code and GitHub API behaviour this repo depends on. A fact is admitted only with either a quoted vendor-doc source with a URL, or live read-only data or a run, with an evidence link. Facts about GitHub Actions that the GitHub docs don't state go in [actions-behaviour.md](actions-behaviour.md), which has its own, stricter admission rule. See the Verification section of [workflow.md](workflow.md) for when to check a claim.

## Claude Code skill precedence

**Fact.** When skills share a name, enterprise beats personal (`~/.claude/skills/`), and personal beats project (`.claude/skills/`). A plugin skill and a same-named skill elsewhere both load, because plugin skills are namespaced as `/plugin-name:skill-name`.

**Source.**
- The Claude Code skills docs, section "Resolve skills that share a name" (https://code.claude.com/docs/en/skills): *"Enterprise over personal, and personal over project. With `deploy` in both `~/.claude/skills/` and the project's `.claude/skills/`, `/deploy` runs the personal one."* Checked during triage of [#111](https://github.com/soodoh/agent-workflows/issues/111) on 2026-12-10.
- The same section, in the table row for a plugin skill and a skill at any of the other locations: *"Both load, because plugin skills are namespaced as `/plugin-name:skill-name`"*. Read on 2026-12-10 while addressing the review of PR #131.
- The [PR #73 re-review](https://github.com/soodoh/agent-workflows/pull/73#issuecomment-7574863597) cites the same section.

## `statusCheckRollup` keeps superseded runs

**Fact.** `gh pr view --json statusCheckRollup` lists every run of a check on the head SHA, including superseded ones. A rule over the rollup must judge only the latest run of each check.

**Conditions.** Seen on one PR, where a cancelled run of a check sits next to a newer run of the same check on the same SHA.

**Source.**
- [soodoh/openstudy#217](https://github.com/soodoh/openstudy/pull/217) at SHA `24ac194`: "PR title" shows `CANCELLED` (started 04:16:08Z) next to `SUCCESS` (started 04:16:26Z). Read with `gh pr view 217 -R soodoh/openstudy --json statusCheckRollup` during triage of [#111](https://github.com/soodoh/agent-workflows/issues/111) on 2026-12-10.
- The [#80 run notes](https://github.com/soodoh/agent-workflows/issues/80#issuecomment-7574948025).

## App installation tokens expire after an hour

**Fact.** A GitHub App installation access token expires one hour after it is minted.

**Source.**
- GitHub's docs, "Generating an installation access token for a GitHub App" (https://docs.github.com/en/apps/creating-github-apps/authenticating-with-a-github-app/generating-an-installation-access-token-for-a-github-app): *"The installation access token will expire after 1 hour."* Checked during triage of [#164](https://github.com/soodoh/agent-workflows/issues/164) on 2026-12-10, and again while implementing it the same day.

## Auto-merge mutations: no documented App permission

**Fact.** GitHub's GraphQL reference doesn't say which App permission `enablePullRequestAutoMerge` or `disablePullRequestAutoMerge` needs. Turning auto-merge off on a consumer PR failed once while the App token had `contents: read`, `pull_requests: write`.

**Conditions.** The failure was seen once, on `disablePullRequestAutoMerge` (through `gh pr merge --disable-auto`). The cause was never isolated: no write test with only `contents` changed was run, so `contents: read` is the suspected cause, not a confirmed one. Turning auto-merge on with `contents: read` was never tried.

**Source.**
- GitHub's GraphQL reference for pull requests (https://docs.github.com/en/graphql/reference/pulls) describes the mutations only as *"Enable the default auto-merge on a pull request."* and *"Disable auto merge on the given pull request."*, with no permission or scope listed anywhere on the page. Read in full while implementing [#164](https://github.com/soodoh/agent-workflows/issues/164) on 2026-12-10.
- Review run https://github.com/soodoh/openbudget/actions/runs/48436785401 logged `auto-merge was not enabled on #214, or could not be disabled` with the publish token at `contents: read`; openbudget#214 then merged through auto-merge. The [PR #110 body](https://github.com/soodoh/agent-workflows/pull/110) has the timeline.

## Required status checks accept `neutral` and `skipped`

**Fact.** A required status check passes the ruleset when its conclusion is `success`, `skipped` or `neutral`. A `neutral` `agent-review` check run therefore doesn't block a merge.

**Source.**
- GitHub docs, "About protected branches" (https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-protected-branches/about-protected-branches): *"Required status checks must have a `successful`, `skipped`, or `neutral` status before collaborators can make changes to a protected branch."* Quoted by the [agent review of PR #208](https://github.com/soodoh/agent-workflows/pull/208) on 2026-12-10, which checked it against the page.
