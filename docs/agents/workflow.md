# Workflow conventions

## Vendored skills policy

`.agents/skills/` is vendored from `mattpocock/skills` and tracked by `skills-lock.json`. `.claude/skills` is a symlink to it so Claude Code loads the same skills. Keep `.agents/skills/` unmodified; put repo rules here or in `AGENTS.md`.

## Verification

- Run `dev/lint.sh` before committing. It runs the CI checks: shellcheck on the scripts, actionlint on the workflows and `templates/agents.yml`, and zizmor, at the versions pinned in `.github/workflows/ci.yml`.
- Scripts take their inputs from the environment and print `key=value` lines. Dry-run the ones you changed against a consumer repo, read-only, for example `DRY_RUN=1 REPO=soodoh/openfit scripts/find-unblocked.sh` or `ACTOR=soodoh scripts/gate.sh issue implement soodoh/openfit <n>`. Never run a script that writes (comments, labels, dispatches) against a consumer repo without `DRY_RUN=1`.
- When a change renames, moves or splits a job, step, token, guard or concurrency group, or changes what one does, grep `README.md` for the old name and for the behaviour it describes, and update every hit in the same PR. A workflow or script diff that makes a README claim untrue is a Standards finding in review.
- To test a script's write path offline (scripts with no `DRY_RUN`, like `review-result.sh` and `pr-closed.sh`, or whose `DRY_RUN` exits before the writes), put a stub `gh` first on `PATH`. It logs its arguments to a file and prints canned JSON for the calls the script makes. Run the script under `timeout 60` with `</dev/null`, so a stub or script that reads stdin fails fast instead of hanging. The real `gh` applies `--json` and `--jq` itself, so the stub must print output that is already filtered for those calls. Check the result by reading the logged calls: the comments, labels and dispatches the script would have made.
- A workflow change can't be run from a PR: the consumers call `@main`. Say in the PR body how the owner can check it after merging, for example `gh workflow run agents.yml -R soodoh/<repo> -f task=smoke`, or which event will exercise it.

## Pull requests

- Use `gh pr create --body-file - <<'EOF'` so backticks in the body don't trigger command substitution.
- List what the change does to the consumer repos, and whether their `agents.yml` needs a sync from `templates/agents.yml`.
