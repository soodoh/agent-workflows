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

## Listing workflow runs: `status` filters by conclusion, at most 1,000 per search

**Fact.** `GET /repos/{owner}/{repo}/actions/workflows/{workflow_id}/runs` takes the workflow file name as `workflow_id`, and its `status` parameter filters by a run's status or its conclusion, on the server. With `created`, `status` and the other listed filters it returns at most 1,000 runs per search. `status=startup_failure` is not among the documented values, but it filters correctly.

**Source.**
- GitHub's REST docs, "List workflow runs for a workflow" (https://docs.github.com/en/rest/actions/workflow-runs#list-workflow-runs-for-a-workflow): `workflow_id` is *"The ID of the workflow. You can also pass the workflow file name as a string."*; `status` *"Returns workflow runs with the check run `status` or `conclusion` that you specify. For example, a conclusion can be `success` or a status can be `in_progress`."*, and *"Can be one of: `completed`, `action_required`, `cancelled`, `failure`, `neutral`, `skipped`, `stale`, `success`, `timed_out`, `in_progress`, `queued`, `requested`, `waiting`, `pending`"*; and *"This endpoint will return up to 1,000 results for each search when using the following parameters: actor, branch, check_suite_id, created, event, head_sha, status."* Checked during triage of [#219](https://github.com/soodoh/agent-workflows/issues/219) on 2026-12-10, and again while implementing it the same day.
- `startup_failure`: live read-only data on 2026-12-10. `status=startup_failure` on soodoh/openfit's `agents.yml` returned exactly its 5 `startup_failure` runs of 2026-12-09 (for example https://github.com/soodoh/openfit/actions/runs/48260239873), as recorded in the [#219 triage brief](https://github.com/soodoh/agent-workflows/issues/219), and `scripts/collect-retro.sh` listed the same 5 when run read-only against openfit while implementing #219.

## Claude Agent SDK: `permission_denials` on the result message

**Fact.** Every result message of the Claude Agent SDK (success and error variants) carries `permission_denials`, an array of `SDKPermissionDenial` objects, each with `tool_name`, `tool_use_id` and `tool_input` (an object), and optionally `auto_mode_unchecked`. It is the authoritative record of the session's denials.

**Conditions.** That claude-code-action's `execution_file` holds this field on its result message, in this shape, is not yet seen in a real run: no execution file is uploaded. The action pushes every SDK message into the file and logs `permission_denials_count` from the same field.

**Source.**
- The Agent SDK TypeScript reference (https://code.claude.com/docs/en/agent-sdk/typescript): on both `SDKResultMessage` variants, *"`permission_denials: SDKPermissionDenial[];`"*; *"`type SDKPermissionDenial = { tool_name: string; tool_use_id: string; tool_input: Record<string, unknown>; auto_mode_unchecked?: "no_check_in_session" | "no_verdict"; };`"*; and, in the `SDKPermissionDeniedMessage` section, *"`permission_denials` on the result message is the authoritative record."* Checked during triage of [#254](https://github.com/soodoh/agent-workflows/issues/254) on 2026-12-10, and again while implementing it the same day.

## `mergeable` is null while GitHub computes it

**Fact.** A pull request's `mergeable` can read `null` (`UNKNOWN` in `gh pr view --json mergeable`) while GitHub computes it in the background; a later read returns `true` or `false`. A script that decides on mergeability must poll past `UNKNOWN` (`pr_view_settled` in `scripts/lib/common.sh` does) rather than act on one read. Whether a merge into the base resets the value to `null` is not documented and was not checked.

**Source.**
- GitHub REST docs, "Get a pull request" (https://docs.github.com/en/rest/pulls/pulls#get-a-pull-request): *"The value of the mergeable attribute can be true, false, or null. If the value is null, then GitHub has started a background job to compute the mergeability. After giving the job time to complete, resubmit the request. When the job finishes, you will see a non-null value for the mergeable attribute in the response."* Quoted in the triage brief of [#176](https://github.com/soodoh/agent-workflows/issues/176) and checked again against the page on 2026-12-10 while implementing it.

## Claude Code command hooks: environment, blocking and parallel runs

**Fact.** A `PreToolUse` command hook inherits the Claude Code process's environment (so `gh` in a hook sees the session's `GH_TOKEN` and `GH_REPO`) and runs in the current directory. Without `args`, its `command` string runs through `sh -c`. Exit code 2 blocks the tool call and returns the hook's stderr to the model. All hooks that match an event run in parallel. A command hook may run for 600 seconds by default.

**Source.** The Claude Code hooks reference (https://code.claude.com/docs/en/hooks), read on 2026-12-10 while implementing [#241](https://github.com/soodoh/agent-workflows/issues/241) and [#247](https://github.com/soodoh/agent-workflows/issues/247):
- Common input fields: *"A hook process inherits the parent environment, apart from the `OTEL_*` exporter variables that Claude Code removes from every subprocess it spawns and, when `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB` is set to `1`, the variables it strips."*
- Exec form and shell form: *"Shell form runs when `args` is absent. The `command` string is passed to a shell: `sh -c` on macOS and Linux, …"*
- Exit code 2: *"Exit with code 2 to block the action. On events that can block, Claude Code stops the action: a `PreToolUse` hook blocks the tool call, for example, …"* and *"The message that comes with the block is your hook's stderr."*
- Hook handler fields: *"When an event fires, its matching hooks run in parallel."* and *"Handlers run in the current directory with Claude Code's environment."*
- Timeouts: *"By default, a `command`, `http`, or `mcp_tool` hook can run for 600 seconds, …"*
