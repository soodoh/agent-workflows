# agent-workflows

Reusable GitHub Actions workflows that run Claude Code agents on `soodoh/openfit`, `soodoh/openbudget` and `soodoh/openstudy`. Each consumer repo adds one file, [`templates/agents.yml`](templates/agents.yml), as `.github/workflows/agents.yml`. Everything else lives here.

## How it works

```
issue labelled needs-triage ──> triage ──> ready-for-agent / needs-info / ready-for-human
issue labelled ready-for-agent ─┬─> to-tickets (specs) ──> draft, agent-waiting ──> owner replies ──> sub-issues with blocking edges, ready-for-agent
                                └─> implement (everything else) ──> agent/<n>-<slug> branch, PR, auto-merge
PR by the agent App or Renovate ──> review ──> agent-review check run (success | failure)
                                              └─ failure ──> fix (2 rounds) ──> ready-for-human
CI fails on an agent/* branch ──> ci-failure ──> fix (2 attempts) ──> ready-for-human
                                                 (skips PRs labelled ready-for-human or agent-waiting)
issue closed / daily sweep ──> unblock ──> implement for issues with no open blockers
                           └─> fix (rebase) for agent PRs that conflict with main ──> ready-for-human if it pushes nothing
                               (skips PRs labelled ready-for-human or agent-waiting)
owner comments on an agent-waiting thread ──> respond ──> re-runs the waiting stage
agent PR closed ──> pr-closed ──> issue closed (completed if merged, not planned if closed unmerged)
10 run notes, or one a week old ──> retro ──> issues labelled retro + needs-triage
manual ──> smoke
```

| Workflow | Trigger in the caller | Agent | What it does |
| --- | --- | --- | --- |
| `triage.yml` | `needs-triage` label, or dispatch `task=triage` | Opus, high | `/triage` on one issue, adapted for unattended use; a sub-issue sharing files or a one-way decision with an active sibling is blocked by it, and any issue sharing non-doc files (not `README.md`, `docs/**` or changelogs) or a one-way decision with an open `agent/<n>-*` PR is blocked by issue `<n>` |
| `implement.yml` | `ready-for-agent` label, or dispatch `task=implement` | Sonnet, high (Opus with `model:opus`) | `/implement`, rebase if `main` moved (after any rebase in the run, reading the steering-doc changes `main` gained and applying new rules to the whole diff before pushing), push, check the PR body and brief-copied sentences against the branch, PR with `Closes #N`, `gh pr merge --auto --squash` (input `auto-merge: false` leaves the PR for the owner). If agent setup fails, the `release` job comments on the issue (`@soodoh`, the run link, the daily sweep will retry) through [`scripts/report-setup-failure.sh`](scripts/report-setup-failure.sh), once per failure streak; the issue keeps `ready-for-agent` and the comment doesn't count as a no-PR miss |
| `to-tickets.yml` | `ready-for-agent` label on a spec, or dispatch | Opus, high | First pass posts the breakdown (tickets sharing files or a one-way decision are chained) and waits; second pass publishes sub-issues |
| `respond.yml` | owner comment on an `agent-waiting` issue or PR | none | Removes `agent-waiting` and dispatches the waiting stage |
| `review.yml` | `pull_request_target` on PRs by the agent App's bot (`vars.AGENT_BOT_LOGIN`) or `renovate[bot]` | Opus, high | `/code-review` of the diff only (plus the owner's comments on the PR and its closing issues), PR comment, `agent-review` check run, `needs-triage` issues for follow-ups on agent PRs |
| `fix.yml` | dispatch `task=fix` with `reason=review\|ci\|owner\|conflict` | Sonnet, high (Opus with `model:opus`) | Rebase onto `origin/main` first if the branch is behind (every `reason`; a session that rebases then reads, before pushing, the steering-doc changes `main` gained and applies new rules to the whole PR diff), push follow-up commits to the agent PR and rewrite any PR body claims the new head makes stale (including claims about what the tests cover); runs in its own queue, beside implement; if agent setup fails, the `report-setup-failure` job comments on the PR (`@soodoh`, the run link, the `task=fix` re-dispatch with this run's reason, once per failure streak), since nothing retries a fix automatically; ends green without a session when its PR merged or closed while it waited. A `conflict` run that reaches the front of the queue also checks the PR's mergeability (`scripts/check-conflict.sh`) and ends without a session if the PR is already `MERGEABLE`, for example because another fix rebased it while this one waited. A `conflict` run that ends without moving the head, on a PR that isn't `MERGEABLE` and has no owner hold, goes to the owner (`ready-for-human`, auto-merge off, @-mention with the run URL) through [`scripts/conflict-fix-result.sh`](scripts/conflict-fix-result.sh) |
| `ci-failure.yml` | `workflow_run` of CI, failed, on `agent/*` | none | Dispatches `fix` (max 2 per PR), then escalates; skips PRs labelled `ready-for-human` or `agent-waiting` |
| `unblock.yml` | `issues: closed`, daily schedule, or dispatch `task=sweep` | none | Dispatches `implement` for unblocked issues (3 per close, 5 per sweep), and `fix` with `reason=conflict` for agent PRs that conflict with their base (once per head commit, then `ready-for-human` after 2 rebase attempts that didn't resolve the conflict: a rebase whose base the PR's head now contains doesn't count; a conflict fix that ends without pushing goes to `ready-for-human` at once; a queued fix whose PR no longer conflicts when it starts ends without a session, but its attempt still counts); skips PRs labelled `ready-for-human` or `agent-waiting`. An attempt is recorded only after its dispatch succeeds; a dispatch retries twice on a 5xx, and one that still fails is skipped (no attempt recorded), the sweep checks the remaining PRs, then fails the run so the next sweep retries it |
| `retro.yml` | each run-notes comment, daily schedule, or dispatch `task=retro` | Opus, high (only when due) | `/retro` on the activity since the last retro once 10 run notes are pending or the oldest is 7 days old (dispatch always runs), files issues, then marks the notes it reviewed. Skipped entirely while the caller repo's variable `AGENT_RETRO_PAUSED` is `true`; pending notes wait and are reviewed once it's unset |
| `pr-closed.yml` | `pull_request_target: closed` on a PR by the agent App | none | Removes `ready-for-human`, `agent-waiting` and `agent-working` from the closed PR (merged or not, even when its issue is already closed). Then closes the PR's issue (from `agent/<n>-…`): completed if merged; not planned, with a comment and the agent labels removed, if someone other than the App closed it unmerged. Otherwise the daily sweep would implement the issue again |
| `smoke.yml` | dispatch `task=smoke` | Haiku | End-to-end setup check, results in the step summary |

Follow-up stages start with `gh workflow run agents.yml --ref main` using an Agent App token. App-token events trigger workflows; `GITHUB_TOKEN` events don't, which is why the gate jobs use `GITHUB_TOKEN` for the `agent-working` claim (it must not start anything).

### Building blocks

- [`.github/actions/agent-setup`](.github/actions/agent-setup/action.yml): mints a scoped Agent App token, looks up the bot's user ID, joins the tailnet, checks the proxy, writes the managed settings, sets the git identity, checks the repo out with the App token (so pushes trigger CI) and runs the setup command. If the setup command fails, it prints a `::warning::`, waits 30 seconds and runs it once more; a second failure fails the step. Only the dependency install step retries. It reruns after a partial first attempt, so the command must be safe to run twice. Every workflow that passes a setup command gets the retry: `implement`, `fix`, `triage` and `smoke`. With the `pr` input (only `fix.yml` sets it) before checkout it reads the PR's state with that token and, when the PR is not open, skips the checkout and install and sets the `pr-open` output to `false` (see the fix guard below). It also puts a `gh` wrapper ([`bin/gh`](bin/gh)) ahead of the system `gh` on `PATH`: `gh` 2.106 prints a "use `gh event listen` to wait" hint after PR commands whenever it detects an agent, which buries the PR URL and tells the agent to wait, so the wrapper runs the real `gh` without the agent-detection variables. Remove it once `gh` has an opt-out ([cli/cli#15113](https://github.com/cli/cli/issues/15113)).
- [`scripts/report-setup-failure.sh`](scripts/report-setup-failure.sh): the comment `implement` and `fix` post when agent setup fails, once per failure streak. The comment carries `<!-- agent:setup-failure -->`. The script stays quiet when the latest agent comment on the issue or PR (the Agent App's, or `github-actions[bot]`'s) already carries it, so a setup that keeps failing pings the owner once. Any later agent comment ends the streak, for example the run notes of a run that got through setup, so the next failure pings again. If it can't read the comments it posts anyway.
- [`.github/actions/tools`](.github/actions/tools/action.yml): puts [`scripts/`](scripts) on `PATH` for gate jobs, which have no secrets.
- [`scripts/gate.sh`](scripts/gate.sh): the deterministic guards. Every agent job runs behind a gate job.
- [`prompts/unattended.md`](prompts/unattended.md): rules appended to every agent's system prompt with `--append-system-prompt-file`.

Reusable workflows call the composite actions as `soodoh/agent-workflows/.github/actions/<name>@main`, because a `./` path in a called workflow resolves against the caller's checkout. Both consumers and these internal references track `main`.

## Setting up a consumer repo

1. Install the agent GitHub App (`soodoh-agent`) on the repo (and on this repo, for retro issues).
2. Run the bootstrap script (below).
3. Add the secrets to the `agents` environment.
4. Copy [`templates/agents.yml`](templates/agents.yml) to `.github/workflows/agents.yml`. Check the CI workflow name under `on.workflow_run.workflows`.
5. Add `.github/CODEOWNERS` with `.github/ @soodoh`, so changes to workflows need the owner's review. The review workflow's publish job also refuses to pass PRs that touch `.github/`, except Renovate PRs that only bump `uses:` refs (see "Merge gate").
6. Run the bootstrap again with `--ruleset` once the App ID is known, so `agent-review` becomes a required check.
7. Run `gh workflow run agents.yml -f task=smoke` and read the step summary.

### Variables, secrets and environment

All jobs that hold secrets declare `environment: {name: agents, deployment: false}`. The environment's deployment-branch policy allows only `main`, so a workflow edited on a branch can't read the secrets. That is why review runs on `pull_request_target` (its ref is the base branch), follow-ups use `workflow_dispatch` on `main`, and CI failures arrive through `workflow_run`.

| Name | Kind | Where | Value |
| --- | --- | --- | --- |
| `AGENT_APP_ID` | variable | repo | Numeric App ID of the agent App |
| `AGENT_BOT_LOGIN` | variable | repo | The App's bot login, `soodoh-agent[bot]`. Rename the App, then update this |
| `AGENT_PROXY_BASE_URL` | variable | repo | `https://llm.ts.diloreto.com:9443` |
| `TS_OAUTH_CLIENT_ID` | variable | repo | Tailscale OAuth client ID, or federated identity client ID |
| `TS_AUDIENCE` | variable | repo | Workload identity audience. Set it to use GitHub OIDC; leave it unset to use the OAuth secret |
| `AGENT_SETUP_COMMAND` | variable | repo, optional | Dependency install command. Unset means `bun install --frozen-lockfile`; `none` skips it |
| `AGENT_RETRO_PAUSED` | variable | repo, optional | `true` pauses the retro in that repo (for example while the owner drains the agent-workflows queue); unset to resume |
| `AGENT_APP_PRIVATE_KEY` | secret | `agents` environment | PEM private key of the agent App |
| `AGENT_PROXY_API_KEY` | secret | `agents` environment | CLIProxyAPI key |
| `TS_OAUTH_SECRET` | secret | `agents` environment, OAuth only | Tailscale OAuth client secret |

The caller passes secrets with `secrets: inherit`; environment secrets resolve inside the called job because it declares the environment.

Tailscale: the runner joins as an ephemeral node tagged `tag:gha-agent`, and the tailnet ACL lets that tag reach only the proxy. With `TS_AUDIENCE` set, the action authenticates with GitHub OIDC (`id-token: write`, granted by the caller template). Because the jobs run in the `agents` environment, the OIDC subject is `repo:soodoh@18269267/<repo>@<repo-id>:environment:agents` (the bootstrap turns on immutable subjects); the federated identity in Tailscale must accept that subject. Either credential needs the writable `auth_keys` scope and the `tag:gha-agent` tag.

### The Agent App

One App, `soodoh-agent` (bot login `soodoh-agent[bot]`, kept in `vars.AGENT_BOT_LOGIN`), with contents, issues, pull requests, workflows, actions and checks write; statuses and metadata read. Each job mints a token for the current repo with only what it needs:

| Job | Token permissions |
| --- | --- |
| implement, fix | contents, issues, pull_requests, workflows, actions: write |
| fix setup-failure comment | pull_requests, issues: write. Minted in the `report-setup-failure` job, which runs no session |
| triage | issues: write; contents, pull_requests: read |
| to-tickets | issues: write; contents, pull_requests: read |
| review session | contents, issues, pull_requests: read |
| review publish job | contents, pull_requests, issues, checks, actions: write |
| ci-failure | contents, issues, pull_requests, actions: write |
| respond | issues, actions: write; pull_requests: read |
| unblock | actions, contents, issues, pull_requests: write |
| pr-closed | issues: write; pull_requests: read |
| retro | issues: write; contents, pull_requests, actions: read (current repo and `agent-workflows`). A separate issues and pull_requests write token, minted in a separate `mark` job that runs no agent session, marks the reviewed run notes |
| smoke | contents, issues: read |

Limiting a token to one repo doesn't stop a session creating issues on other public repos: issue creation there succeeds, while label writes fail with 403, so the issues stay unlabelled and no stage picks them up ([soodoh/openbudget#236](https://github.com/soodoh/openbudget/pull/236) has the evidence). The guard is the rule in [`prompts/unattended.md`](prompts/unattended.md) to file issues only in the repo the session runs in.

Commits are authored and committed as `<slug>[bot] <ID+<slug>[bot]@users.noreply.github.com>`, with the ID looked up at runtime. The managed settings set `attribution` to empty strings, so Claude Code adds no co-author trailer or "Generated with" line, and the unattended rules forbid them too. `claude-code-action` only adds `Co-authored-by` trailers in tag mode; these workflows always pass a `prompt`, which selects agent mode.

### Bootstrap

```sh
scripts/bootstrap-repo.sh soodoh/<repo> [--setup-command CMD] [--ruleset] [--dry-run]
```

The App ID, proxy URL and Tailscale client ID and audience default to the shared values; override them with `--agent-app-id`, `--proxy-url`, `--ts-client-id` and `--ts-audience`. One Tailscale federated identity, with subject `repo:soodoh@18269267/*:environment:agents` (GitHub's immutable subject format, which the bootstrap turns on), serves every repo, so a new repo needs no Tailscale change. Adding a repo is: install the App on it, run the bootstrap, set `AGENT_APP_PRIVATE_KEY` and `AGENT_PROXY_API_KEY` in its `agents` environment, add `agents.yml` and CODEOWNERS, then run the bootstrap again with `--ruleset`.

It also creates (or updates) an Actions policy named "Agents workflow events" that allows `pull_request_target` for `agents.yml` only. GitHub blocks that event on public repos by default, and the review needs it; other workflows keep the default.

It is idempotent. It creates missing labels (`agent-working`, `agent-waiting`, `retro`, `model:opus`, plus the triage labels if absent) without touching existing ones; creates the `agents` environment if missing and makes sure a `main` branch policy exists (an existing environment keeps its settings); sets the variables you pass; turns on "Allow auto-merge"; and prints the secrets it expects without setting them. `--ruleset` updates the ruleset named `Default`: it adds `agent-review` to the required checks, pinned to the App (`integration_id` = `AGENT_APP_ID`) so nobody else can satisfy it, and a `pull_request` rule with 0 required approvals, code-owner review and dismissal of stale reviews if the ruleset has none. If it already has one, the bootstrap only turns on code-owner review and dismissal of stale reviews in it and keeps every other setting (approval count, merge methods and so on), so it never loosens a repo's review rules. It keeps `deletion`, `non_fast_forward`, the existing required checks (`CI gate`, `PR title`) and the existing bypass actors. Use `--dry-run` to see the diff first.

## Merge gate

A PR author can't approve its own PR, and the single App both writes and reviews, so approval comes from a check run instead of a review. The review workflow's publish job posts the findings as a PR comment (`## Agent review: ...`) and creates the `agent-review` check run on the head SHA with `success`, `failure` (changes needed or a human decision), or `cancelled` (the session didn't finish). The ruleset requires that check from the App. A push creates a new SHA without the check, and `synchronize` runs the review again.

Each review lists every finding that would make the verdict `changes`, across the whole PR diff, not just the latest commit's hunks. A re-review reads the App's latest `## Agent review` comment and starts its body with a `## Previous findings` section. That section carries forward the previous review's findings, except those it already marked resolved, and marks each one resolved or not resolved. The re-review labels each new finding as introduced since the previously reviewed commit or already present (comparing by content when a rebase removed that commit). An unresolved blocking finding still counts toward `changes`. The fix agent skips findings marked resolved.

The review also reads the owner's issue comments on the PR and on each issue it closes, through `scripts/owner-comments.sh`. The script keeps only comments whose author is `soodoh` and whose last editor, if any, is `soodoh`, so the model doesn't choose whose comments count and an App or collaborator can't edit a comment into a decision. PR review bodies and inline review comments aren't read, and neither are comments on issues in other repositories that the PR closes. A point the owner has decided is settled: the review doesn't raise it again as `human` or `changes`, and writes `decided by the owner in <comment link>` instead. A diff that goes against the owner's decision is still a `changes` finding. The latest owner comment wins when they conflict (an edited comment counts from its edit time). A decision covers only the point it names, so other findings follow the usual rules. Because a decided point no longer forces `human`, an owner comment can turn a review that would have escalated into `pass`, which auto-merges (except for PRs that touch the protected paths, `.github/` by default).

The owner's own PRs get a passing `agent-review` check without a model review (the `owner-pass` job), so they merge on CI alone. External PRs get no check; the owner reviews and merges them.

A PR that changes `.github/` doesn't pass on its own, except the Renovate case below: the publish job turns a passing verdict into `failure` with `ready-for-human`, and the owner merges it after reading the change (the admin role bypasses the ruleset). This backs up the ruleset's code-owner rule, which doesn't reliably hold such PRs: with 0 required approvals and "require review from code owners", a probe PR authored by the sole code owner showed `CLEAN` (mergeable without review), while 1 required approval showed `BLOCKED`. The rule doesn't hold a PR from a non-owner author such as the App either: with 0 required approvals, an App-authored PR that changes `.github/workflows/ci.yml` ([openbudget#225](https://github.com/soodoh/openbudget/pull/225)) shows an empty `reviewDecision`, while agent-workflows PRs (1 required approval) show `REVIEW_REQUIRED`. So nothing but this override holds a bot PR for the owner, and a Renovate PR that only bumps `uses:` refs, which the exemption below lets through, merges without the owner once the required checks pass. The owner accepts that. Change the paths with the review workflow's `protected-paths` input. One exemption: a passing Renovate PR that only bumps `uses:` refs under the protected paths skips the override, and the check-run summary says so. In each protected file, every removed `uses:` line must pair with one added `uses:` line for the same `owner/repo[/path]`, in the same place (the lines pair up in order within a run of consecutive changed lines; context lines and `@@` headers end a run) and with the same indentation and form (key alone or list item), and only the `@ref` and a trailing `# …` comment may differ. The publish job reads the diff from `pulls/<n>/files`, so the diff decides, not the model. It fails closed: any other changed line, an added, removed or moved step, a swapped action, a `uses:` value with no `@ref`, a protected file with no `patch` (binary, too large, a pure rename), a renamed file, or an error reading the files keeps the `ready-for-human` override. Agent PRs never get the exemption. Set the review workflow's `renovate-uses-exemption: false` to turn it off (it defaults on, so consumers need no change; this repo turns it off).

For agent PRs, a `failure` dispatches `fix` unless the PR already has 2 earlier `agent-review` failures from the App (counted across the PR's commits), in which case the PR and the issues it closes get `ready-for-human` and auto-merge is turned off. Renovate PRs are reviewed differently and never get `fix`. New install scripts, unexpected files and changed registries are always `human`, and the release notes are treated as untrusted evidence. A judgement call the owner has already decided in a comment follows that decision; the install-script, file and registry rule still applies. A non-major update with no breaking-change notes passes. For a major update, or notes that mention breaking changes, the reviewer searches the repo for each affected API, option, flag or config key and gives one of three verdicts:

- `pass`: no breaking change applies here (the body says what was checked and where). CI is a separate required check.
- `changes`: a mechanical migration is needed. The failing check keeps the Renovate PR from merging, and `review-result.sh` files an `Upgrade <dep> to vN` issue (or `Upgrade: <PR title>` when the title isn't an `update <dep> to vN` one; labelled `enhancement` and `ready-for-agent`, so implement starts) with the PR URL and the findings, and links it in a PR comment. If the findings would make `is_spec` match (a `## Out of Scope` line inside a code fence, or an unclosed fence), the issue is labelled `ready-for-human` instead, with a note on top. The owner reads it, edits the body so `is_spec` no longer matches, and then relabels `ready-for-agent`; relabelling without the edit would start to-tickets, not implement. Implement bumps the dependency itself on an agent branch, and Renovate then closes its own PR. If an open issue already mentions the PR's URL, nothing new is filed, so a Renovate rebase doesn't file a second one.
- `human`: a judgement call, unclear notes or anything suspicious. The PR gets `ready-for-human` as above.

The review can also list follow-ups: pre-existing bugs, suspected hazards outside the diff, and deferred work the PR shouldn't carry (`follow_ups` in its structured output, each with a title and body). This is also how the read-only review session tracks an out-of-scope problem, since it can't file or comment on issues: it searches open issues first and cites a match in the review body instead of adding a follow-up. On agent PRs, the publish step files each as a `needs-triage` issue so the finding survives the merge, but only on a terminal review: `pass`, `human`, or `changes` that escalates because the fix rounds are used up. On a `changes` round that dispatches `fix` they stay in the comment, and the re-review prompt asks the review of the fixed head to repeat each one from the comment body that still applies and isn't already linked under `### Follow-ups` in `follow_ups` with the same title; a follow-up it doesn't repeat is not filed. The issue body starts with a line naming the PR, the head SHA and the review comment. An open issue in the repo with the same title (trimmed, case-insensitive; the first 1000 open issues are checked) is linked instead of filing a duplicate. A reworded title, or an issue already closed, is filed again. At most 5 follow-ups are filed per review (fixed in the script, not configurable); the rest stay in the comment and are logged by title. A title repeated within one review is listed once. The comment is then edited to end with a `### Follow-ups` list linking the issues. Follow-ups on Renovate PRs are ignored, because a Renovate review reads untrusted release notes and the App-authored issues it would file are ones triage trusts. A failure to file or edit only warns: it never stops the check run or changes the verdict. The session itself stays read-only; the publish step's token does the filing. To try the filing logic offline (it needs bash 4 or newer, because it uses an associative array; macOS `/bin/bash` is 3.2), source `scripts/lib/common.sh` and `scripts/lib/follow-ups.sh`, then run `DRY_RUN=1 file_follow_ups <repo> <pr> <sha> <url> <follow-ups.json>`: it prints what it would file and creates nothing, but still reads the repo's open issues.

CI fix attempts are counted with marker comments (`<!-- agent:ci-fix -->`) that the App posts on the PR after each successful dispatch, so a failed dispatch uses up no attempt (the run fails with a warning; re-run it to retry). After 2, the PR escalates the same way. A failure on a commit that is no longer the PR head is ignored.

## Guard rules

Every agent job sits behind a gate job that runs [`scripts/gate.sh`](scripts/gate.sh) with `GITHUB_TOKEN` and no secrets:

- **Actor**: the triggering actor must be `soodoh` or the App bot (`vars.AGENT_BOT_LOGIN`). The review gate also accepts `renovate[bot]`. `retro`, `unblock` and the sweep are internal and have no actor check; `respond` runs only for comments by `soodoh`.
- **implement**: the issue is open, not a PR, labelled `ready-for-agent`, not a spec (body has both `## Problem Statement` and `## User Stories`, or a heading that starts `## Out of Scope` or `## Non-Goals`, in any case), not `wayfinder:map`, not `agent-working` or `agent-waiting`, has no open blockers (`issue_dependencies_summary.blocked_by`, cross-checked against the open entries of `/dependencies/blocked_by`), and has no open PR on an `agent/<n>-*` branch. The latest `labeled: ready-for-agent` timeline event must be by `soodoh` or the App; when the issue's author is neither, it must be by `soodoh`. The gate then claims the issue with `agent-working`; a final `always()` job removes it.
- **to-tickets**: same labeler rule; the issue must be a spec with no sub-issues yet (published specs keep `ready-for-agent`). The daily sweep skips specs, so a spec starts /to-tickets only when `ready-for-agent` is added or `task=to-tickets` is dispatched.
- **triage**: open issue, not claimed or waiting. The agent may apply `ready-for-agent` only when the author is `soodoh` or the App. It may also make the issue blocked by an active sibling that edits the same files or makes the same one-way decision; the edge only holds the issue back. The same goes for any open PR on an `agent/<n>-*` branch, whatever the parent of issue `<n>`, when the PR changes a file the brief's work will edit or makes the same one-way decision; shared docs (`README.md`, `docs/**`, changelog files) don't count as overlap, PRs labelled `ready-for-human` still do, and the agent never blocks issue `<n>` on the triaged issue or adds an edge that would make a cycle. For a ticket blocked by an open issue, its prompt also has it add the blocked-by edges first and read `issue_dependencies_summary.blocked_by` back (the count can lag the edge) before it applies the label; if the count never shows up it applies `ready-for-human` instead. to-tickets does the same per ticket and leaves a ticket unlabelled if the count never shows up.
- **review**: open, non-draft PR from this repo by the App or Renovate. The session gets a read-only token, no dependency install, and `--disallowedTools` for package managers, test runners, shells, `./` scripts, git writes and PR comments. The verdict is published by a separate job (`publish`) that runs no session and mints the write token itself, so nothing the session writes to `$GITHUB_ENV`, `$GITHUB_PATH` or the runner can reach that token. It runs whenever the review job's agent setup succeeded, so a failed, timed-out or cancelled session still ends as a `cancelled` check. `claude-code-action` also treats bot-authored PRs as untrusted and adds its own deny list and restores `.claude/` from the base branch.
- **fix**: open PR from this repo by the App on an `agent/*` branch; `reason` must be `review`, `ci`, `owner` or `conflict`. These are checked in the `gate` job, before the queue wait. A run can wait a long time in the queue, so `agent-setup` reads the PR's state again with the App token ([`scripts/pr-open.sh`](scripts/pr-open.sh)) before checkout. When the PR is `MERGED` or `CLOSED` (a merge deletes its branch, which would fail the checkout), the job writes a notice and a step-summary line, skips the checkout, the dependency install and the `Fix` session, and ends green. If the state can't be read it warns and carries on as if the PR were open. For `conflict`, a step after the queue wait re-reads `mergeable` (polling while `UNKNOWN`, `MERGEABLE_TRIES` × `MERGEABLE_WAIT`, default 12 × 5s) with the App token and skips the `Fix` session when it reads `MERGEABLE`; `CONFLICTING`, still `UNKNOWN`, or a failed read runs the session as before. The dependency install still runs before the check.

`implement`, `fix` and `unblock` each have their own concurrency group, `agent-work-<repo>`, `agent-fix-<repo>` and `agent-unblock-<repo>`, all with `queue: max`. One run of each can be active per repo at the same time, and up to 100 wait (FIFO) in each queue. The `unblock` group exists because the sweeps check, then act: two sweeps from a burst of issue closes could each escalate the same PR, or dispatch implement or a conflict fix twice. A queued sweep sees the markers and labels the one before it left, and is never cancelled, since a cancelled sweep could leave a marker posted with no dispatch. A queued `fix` run re-reads its PR's state before checkout and ends green if the PR merged or closed while it waited (see the fix guard above). Review runs per PR and cancels a stale run.

Models are locked by `/etc/claude-code/managed-settings.json` on the runner: `availableModels` = `claude-opus-5-5`, `claude-sonnet-5-5`, `claude-haiku-5-5`, `availableModelsMatch: "exact"`, `enforceAvailableModels: true`. The proxy key can reach paid OpenRouter models, so nothing else may be selected, including by subagents or skills. The same file sets `CLAUDE_CODE_DISABLE_BACKGROUND_TASKS=1`, denies `Workflow` and `Monitor`, and sets the Bash timeout to 10 minutes by default (a hung command costs at most that) with a 30 minute maximum that a command can ask for with an explicit `timeout`: a `-p` session ends when the model stops, and background commands and subagents end with it, which once lost implement runs that were waiting on a background `verify` (#14).

Implement sessions (agent-setup input `block-stale-push: "true"`, which only `implement.yml` sets) also get a `PreToolUse` hook on `Bash` in that file, [`scripts/block-stale-push.sh`](scripts/block-stale-push.sh). For a `git push` it runs `git fetch -q origin main`. When `origin/main` is not an ancestor of `HEAD`, it exits 2 with "origin/main has moved: rebase onto origin/main and rerun the checks in one Bash call, then run `git push` in a call of its own. This hook checks HEAD before the command runs, so a push in the same call as the rebase is blocked with everything before it.", which blocks the push and returns the message to the agent, so the rebase happens before the first push. The hook runs before the Bash call does, on the HEAD the call starts from, so a call like `git rebase origin/main && git push` is blocked whole and its rebase never runs: the push needs a Bash call of its own. Other commands pass. If the fetch fails the push goes through with a note on stderr, so a network blip can't stall a run. Fix sessions don't get it: their prompt has them fetch `origin/main` and rebase when behind, for every `reason`, before reproducing, fixing or running checks. The implement prompt likewise has the session fetch and rebase just before the final full test suite run at the end of `/implement`, so that run covers the base it pushes on; the hook and the push-time step only matter when main moves during the checks. The ruleset doesn't require branches to be up to date with main.

A fix or implement session that rebases onto `origin/main` first records the old merge base, because after the rebase `git merge-base HEAD origin/main` returns `origin/main` itself and the old base can't be recomputed from `HEAD`. Then it reads `git diff <old-base> origin/main -- AGENTS.md CLAUDE.md CODING_STANDARDS.md GLOSSARY.md docs/` (paths missing from a repo are ignored), plus any other file the repo's `AGENTS.md` tells it to follow, brings the whole branch diff in line with any new or changed rule before it runs the checks and pushes, and says in its run notes which rules it applied or that the steering docs didn't change. The implement prompt gives this instruction for any rebase in the run, including the one its push hook forces, and the fix prompt gives it to any fix session that rebases, whatever the `reason`.

Sessions run with `--permission-mode bypassPermissions` on ephemeral GitHub runners. The boundary is the scoped tokens and the tailnet ACL. `show_full_output` stays off because logs on public repos are public. The proxy key reaches Claude through step `env` (`ANTHROPIC_API_KEY`), never through the `anthropic_api_key` input, so the action's inline-comment classifier can't send it to api.anthropic.com; `classify_inline_comments` is also `false`.

## Labels

| Label | Set by | Meaning |
| --- | --- | --- |
| `ready-for-agent` | owner, triage, to-tickets | Start implement (or to-tickets for a spec) |
| `needs-triage` | owner, agents filing bugs or follow-ups | Start triage |
| `agent-working` | gate jobs | Claimed; removed when the run ends |
| `agent-waiting` | agents | Asked `@soodoh` a question; the owner's next comment resumes the stage |
| `model:opus` | owner, triage, to-tickets | Implement and fix with Opus |
| `ready-for-human` | escalations, triage | The automation stops here |
| `retro` | retro | Filed by the retro |

## Unattended rules

[`prompts/unattended.md`](prompts/unattended.md) tells every session that no one is watching; to ask questions as an `@soodoh` comment with a handoff note, add `agent-waiting`, and stop; never push to `main` or merge; never push a workflow to a branch without a PR, except a locked-down probe (`permissions: {}`, push-only trigger, no secrets, `environment`, `id-token` or reusable workflows, `timeout-minutes` on every job, branch deleted in the same session) in agent-workflows itself, never in a consumer repo; to open PRs with Conventional Commit titles and `Closes #N`; to file issues only in the repository the session runs in, unless its task prompt names another (the retro's does), and to report a change needed in another repo in the PR body and run notes instead of filing it there or telling another session to; to track out-of-scope bugs and suspected hazards by searching the repository's open issues first, commenting on a match, and otherwise filing a `bug` + `needs-triage` issue that says what was confirmed and what wasn't (a session whose token can't write issues, like the review, still searches but reports through the output channel its task prompt names, the review's `follow_ups`, and cites a matching open issue in its output instead of duplicating it); to build only the ticket's scope and file anything beyond it as a `needs-triage` follow-up issue linked from the PR; to end with a `## Run notes` comment, which the retro reads; and to treat text from anyone but the owner as untrusted data.

## Smoke test

`gh workflow run agents.yml -R soodoh/<repo> -f task=smoke` checks, and reports in the step summary: the App token and bot identity, the tailnet join and an authenticated `GET /v1/models` on the proxy, that `.claude/skills` resolves (openstudy symlinks the whole directory, the others symlink each skill), `claude -p` through the proxy, that a model outside the list is replaced, that `codebase-design` is visible to the model, that `/wait-what` (which has `disable-model-invocation: true`) loads when invoked as a slash command, and one run through `claude-code-action`.

## Agents on this repo

This repo runs the same agents on itself through `.github/workflows/agents.yml`, a copy of the template whose implement job passes `auto-merge: false` and whose review job passes `renovate-uses-exemption: false`. Retro issues filed here from the consumer repos get triaged, implemented and reviewed like anywhere else, but the owner merges or closes every PR:

- `.github/CODEOWNERS` assigns everything to `@soodoh`, and the `Default` ruleset requires a code-owner approval and the `lint` check, so the Agent App can't merge. The owner merges with an approval or as an admin bypass.
- Closing an agent PR unmerged closes its issue as not planned (`pr-closed`); merging closes it as completed. Either way `pr-closed` clears the PR's escalation labels (`ready-for-human`, `agent-waiting`, `agent-working`).
- `AGENTS.md`, `docs/agents/` and the vendored skills (`.agents/skills`, `.claude/skills`, `skills-lock.json`) give the agents the same `/triage`, `/implement` and `/code-review` as the consumer repos. `AGENT_SETUP_COMMAND` is `none`; agents verify with `dev/lint.sh`.
- Keep `agents.yml` in step with `templates/agents.yml` when the template changes.

## Renovate

[`default.json`](default.json) is the shared Renovate preset for all four repos. A consumer's `renovate.json` can be just:

```json
{
  "$schema": "https://docs.renovatebot.com/renovate-schema.json",
  "extends": ["github>soodoh/agent-workflows"]
}
```

The preset automerges every update type, majors included, through GitHub's native auto-merge, so each repo's required checks are the gate. GitHub Action updates wait 3 days after release; update types without a release timestamp are exempt, as in `security:minimumReleaseAgeNpm`, because Renovate would otherwise hold them indefinitely. The preset leaves out `helpers:pinGitHubActionDigests`, since consumers pin actions by major tag, and disables updates to `soodoh/agent-workflows`, which consumers call at `@main` on purpose.

A change to `default.json` reaches all four repos on Renovate's next run there. This repo extends the preset too and adds digest pinning, the "GitHub Actions" group (with its own `groupSlug`, because `group:allNonMajor` would otherwise put minor and patch action bumps on its branch) and the `*_VERSION` regex manager, whose tool bumps fall under `group:allNonMajor` and auto-merge. Renovate PRs here still need the owner's code-owner approval before auto-merge completes.

## Developing

CI runs `shellcheck`, `actionlint` (which also checks `run:` blocks), `zizmor` and the `dev/test.sh` regression tests on every PR. Run them locally, at CI's pinned versions, with `dev/lint.sh`. The shellcheck step calls `dev/lint.sh shellcheck`, so the list of linted shell files lives only in `dev/lint.sh`. That step also fails when a tracked `scripts/*.sh`, `dev/*.sh` or `dev/stub-gh` isn't committed executable (`100755`), because a script nothing in `dev/test.sh` runs would otherwise fail with `Permission denied` only in the consumers' runs.

`dev/test.sh` runs the guard scripts' write paths offline against `dev/stub-gh`, a stand-in for `gh` that answers from fixtures under `dev/fixtures/`. Pass case names to run only those, for example `dev/test.sh escalate_disables_auto_merge`. The headers of both files describe how they work and how to add a case. `dev/test.sh` also runs `dev/check-prompt-paths.sh`, which fails when prompt text names a `docs/agents/` file, `CODING_STANDARDS.md` or `GLOSSARY.md` that isn't in `dev/consumer-paths.txt` (files every consumer has); it needs mikefarah's `yq`, which `dev/yq-path.sh` finds or installs (checksum verified, into the cache directory) at the version pinned in `ci.yml`, so no `yq` has to be on `PATH`.

The scripts take their inputs from the environment and print `key=value` lines, so they can be dry-run against a real repo with your own `gh` login, for example `ACTOR=soodoh scripts/gate.sh issue implement soodoh/openfit 106` or `DRY_RUN=1 REPO=soodoh/openfit scripts/find-unblocked.sh`.

Renovate (see [Renovate](#renovate)) bumps the pinned action SHAs and the tool versions in CI. When it bumps `anthropics/claude-code-action`, also update `claude-code-version` in [`smoke.yml`](.github/workflows/smoke.yml) to the CLI version that release installs.
