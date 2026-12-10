# GitHub Actions behaviour

Actions behaviour this repo depends on that the GitHub docs don't state. The file holds only facts that a run of this repo's own workflows or a probe workflow has verified, not facts taken from third-party issues or forum posts. To add a fact, include the conditions it was checked under and an evidence link: a PR body, run notes or a run URL. See the Verification section of [workflow.md](workflow.md) for when and how to probe.

## Downstream `always()` jobs after an upstream job ends

**Fact.** A downstream job with `needs: [upstream]` and `if: always() && needs.upstream.outputs.<x> == 'success'` runs however the upstream job ends. What it sees:

| Upstream ends by | Downstream runs | Upstream step outcome, read through a job output | Upstream job outputs | Variable the upstream wrote to `$GITHUB_ENV`, read downstream |
| --- | --- | --- | --- | --- |
| a newer run's `concurrency` group cancelling it | yes | `cancelled` | populated | not set |
| hitting `timeout-minutes` | yes | `cancelled` | populated | not set |
| a failing step | yes | `failure` | populated | not set |
| success | yes | `success` | populated | not set |

**Conditions.** The upstream job had job-level `concurrency` with `cancel-in-progress: true`, `timeout-minutes`, step outputs exposed as job outputs, and a step that wrote to `$GITHUB_ENV`. The downstream job was in the same workflow run, and the probe used no secrets. The probe ran on a throwaway `agent/37-probe` branch, since deleted.

**Evidence.**
- [PR #44 body](https://github.com/soodoh/agent-workflows/pull/44), the Evidence section.
- [#37 implement run notes](https://github.com/soodoh/agent-workflows/issues/37#issuecomment-7572339062).

**Consequence.** A job that must run after a session ends, such as the review `publish` job, can use `always()` and read the session's outcome from job outputs. It can't rely on `$GITHUB_ENV` to pass state between jobs.
