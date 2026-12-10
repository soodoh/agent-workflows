# agent-workflows

Reusable GitHub Actions workflows that run Claude Code agents for soodoh/openfit, soodoh/openbudget and soodoh/openstudy. README.md describes every stage, guard and setting; read it before changing anything.

This repo also runs its own agents (`.github/workflows/agents.yml`), with one difference: agent PRs here never auto-merge. The owner reviews, merges or closes every one.

## Commits

Write Conventional Commits (`<type>(<optional-scope>): <description>`) using `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore` or `revert`.

## Changes here reach every consumer repo at once

The consumer repos call these workflows and scripts at `@main`, so a merge changes all three on their next run. Keep changes small and backwards compatible with the consumers' `agents.yml`. A change to `templates/agents.yml` also needs the same change in each consumer repo, which the owner syncs. Say so in the PR body.

## Guardrails

The workflows, `scripts/gate.sh`, `scripts/review-result.sh`, `prompts/unattended.md` and the managed settings in `.github/actions/agent-setup/action.yml` limit what agents can do. Don't loosen a guard (permissions, allowed models, actor checks, merge gates, attempt limits) unless the issue asks for exactly that, and call it out in the PR body.

## Agent skills

### Issue tracker

Issues are tracked in GitHub Issues for `soodoh/agent-workflows` via the `gh` CLI. See `docs/agents/issue-tracker.md`. Most issues come from retros in the consumer repos and name the repo they came from; read the linked runs and issues there for evidence.

### Triage labels

Uses the five canonical triage roles (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

See `docs/agents/domain.md`.

### Workflow

Verification and the vendored-skills policy. See `docs/agents/workflow.md`.
