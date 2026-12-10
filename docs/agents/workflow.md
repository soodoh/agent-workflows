# Workflow conventions

## Vendored skills policy

`.agents/skills/` is vendored from `mattpocock/skills` and tracked by `skills-lock.json`. `.claude/skills` is a symlink to it so Claude Code loads the same skills. Keep `.agents/skills/` unmodified; put repo rules here or in `AGENTS.md`.

## Verification

- Run `dev/lint.sh` before committing. It runs the CI checks: shellcheck on the scripts, actionlint on the workflows and `templates/agents.yml`, and zizmor, at the versions pinned in `.github/workflows/ci.yml`, then the `dev/test.sh` regression tests. CI's shellcheck step runs `dev/lint.sh shellcheck`, so the list of linted shell files lives only in `dev/lint.sh`; add new shell files there.
- Scripts take their inputs from the environment and print `key=value` lines. Dry-run the ones you changed against a consumer repo, read-only, for example `DRY_RUN=1 REPO=soodoh/openfit scripts/find-unblocked.sh` or `ACTOR=soodoh scripts/gate.sh issue implement soodoh/openfit <n>`. Never run a script that writes (comments, labels, dispatches) against a consumer repo without `DRY_RUN=1`.
- When a change renames, moves or splits a job, step, token, guard or concurrency group, or changes what one does, grep `README.md` for the old name and for the behaviour it describes, and update every hit in the same PR. A workflow or script diff that makes a README claim untrue is a Standards finding in review.
- To test a script's write path offline (comments, labels, check runs, dispatches), including scripts with no `DRY_RUN`, like `review-result.sh` and `pr-closed.sh`, or whose `DRY_RUN` exits before the writes, add a case to `dev/test.sh` and fixtures for its `gh` calls in a directory per scenario under `dev/fixtures/` (cases share these, for example `dev/fixtures/review-result/`), instead of writing a throwaway `gh` stub. `dev/stub-gh` applies `--jq` with real `jq`, logs every call with its `--input -` or `--body-file` payload, and fails the case on any call without a fixture or when any fixture it scans has one of the broken setups its header lists. Its header comment also describes the fixture format and matching rule. `dev/test.sh` runs each script under `timeout 60` with `</dev/null`, runs the stub's own cases under `timeout 60` with the case's stdin, and refuses to run without `timeout` or `gtimeout`. Check the result by reading the logged calls: the comments, labels and dispatches the script would have made.
- A workflow change can't be run from a PR: the consumers call `@main`. Say in the PR body how the owner can check it after merging, for example `gh workflow run agents.yml -R soodoh/<repo> -f task=smoke`, or which event will exercise it.
- For a question about how Actions behaves, check the GitHub docs and [actions-behaviour.md](actions-behaviour.md) first. If neither settles it and **the ticket already asks for `.github/` changes**, you may probe, because a probe workflow counts as editing `.github/`.
  - Push a throwaway workflow that uses no secrets to an `agent/<n>-probe` branch, triggered by `on: push` for that branch. `workflow_dispatch` only works for workflows on the default branch.
  - Don't open a PR from that branch, and delete the branch afterwards.
  - Put the result table in the PR body, and add the fact with its evidence link to `actions-behaviour.md` in the same PR.
  - If the ticket doesn't ask for `.github/` changes, don't probe. State the assumption and the open question in the PR body and file a follow-up.
  - Triage can't push. When the ticket asks for `.github/` changes, triage names the open question in the agent brief for the implementer to probe. Otherwise triage notes the open question in the brief for the implementer to carry into the PR body and a follow-up.

## Pull requests

- Use `gh pr create --body-file - <<'EOF'` so backticks in the body don't trigger command substitution.
- List what the change does to the consumer repos, and whether their `agents.yml` needs a sync from `templates/agents.yml`.
