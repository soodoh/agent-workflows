# GitHub Actions behaviour

Actions behaviour this repo depends on that the GitHub docs don't state. The file holds only facts that a run of this repo's own workflows or a probe workflow has verified, not facts taken from third-party issues or forum posts. A new fact must be added with the conditions it was checked under and an evidence link: a PR body, run notes or a run URL. See the Verification section of [workflow.md](workflow.md) for when and how to probe.

## Downstream `always()` jobs after an upstream job ends

**Fact.** In each of the four endings below, a downstream job with `needs: [upstream]` and `if: always() && needs.upstream.outputs.setup-outcome == 'success'` runs. What it sees:

| Upstream ends by | Downstream runs | Upstream session step outcome, read from a job output | Upstream job outputs | Variable the upstream wrote to `$GITHUB_ENV`, read downstream |
| --- | --- | --- | --- | --- |
| a newer run's `concurrency` group cancelling it | yes | `cancelled` | populated | not set |
| hitting `timeout-minutes` | yes | `cancelled` | populated | not set |
| a failing step | yes | `failure` | populated | not set |
| success | yes | `success` | populated | not set |

**Conditions.** Both jobs were plain jobs in the same workflow run, not a called workflow (`uses:`); [the next section](#downstream-always-jobs-in-a-called-workflow) covers that case. The upstream job had job-level `concurrency` with `cancel-in-progress: true`, `timeout-minutes`, step outputs exposed as job outputs, and a step that wrote to `$GITHUB_ENV`. The `setup-outcome` output in the downstream `if:` was `success` in all four cases. The probe used no secrets and ran on a throwaway `agent/37-probe` branch, since deleted.

**Evidence.**
- [PR #44 body](https://github.com/soodoh/agent-workflows/pull/44), the Evidence section.
- [#37 implement run notes](https://github.com/soodoh/agent-workflows/issues/37#issuecomment-7572339062).

## Downstream `always()` jobs in a called workflow

**Fact.** When the upstream and downstream jobs are in a workflow that the caller runs with a job-level `uses:`, a downstream job with `needs: [..., upstream]` and `if: always() && <condition>` runs after the upstream job is cancelled or fails in setup, except when its own `if:` condition is false. When the `review` job's session step succeeded or was cancelled, `publish` read that step's outcome and output from `review`'s job outputs. Four endings were observed, in `review.yml` (`review` → `publish`, whose `if:` is `always() && needs.review.outputs.setup-outcome == 'success'`) and in `implement.yml` (`implement` → `release`, whose `if:` is `always() && needs.gate.outputs.ok == 'true'`):

| Upstream ends by | Downstream runs | What the downstream job read from the upstream job's outputs |
| --- | --- | --- |
| `concurrency` cancel during the session step | yes: `publish` succeeded | `session-outcome` = `cancelled`; `structured-output` empty |
| `concurrency` cancel after the session step succeeded (the job's conclusion was `cancelled`) | yes: `publish` succeeded | `session-outcome` = `success`; `structured-output` held the verdict JSON |
| `concurrency` cancel during `Set up the agent` | no: `publish` was skipped | not read. The skip is what the `if:` gives when `setup-outcome` isn't `success`; the output's value was not read in the run |
| a failing `Set up the agent` step | yes: `release` succeeded | nothing: at the run's commit `release` read no output of `implement`, so this shows that the job runs, not what the upstream outputs hold (see Conditions for #140) |

**Conditions.** The workflows were called from the caller's `agents.yml` with a job-level `uses: soodoh/agent-workflows/.github/workflows/<name>.yml@main`, so the called workflow's jobs ran inside the caller's workflow run. The five `review.yml` runs are this repo's own `agents.yml`, on `pull_request_target`. The `implement.yml` run is soodoh/openbudget's `agents.yml`, on `workflow_dispatch`: openbudget's run of `implement.yml`, whose `implement` job has `concurrency` with `queue: max` and no `cancel-in-progress`, so no cancel applied. The `review` job had job-level `concurrency` with `cancel-in-progress: true`, `timeout-minutes: 45`, and `setup-outcome`, `session-outcome` and `structured-output` exposed as job outputs. Each cancel came from a newer run of the same concurrency group; the check-run annotation reads "Canceling since a higher priority waiting request for agent-review-…-<PR> exists". The `implement.yml` `implement` job failed in `Set up the agent` with "Process completed with exit code 1", not through a cancel. The job `if:` conditions quoted above and the `implement` job's `concurrency` are those on `main` on 2026-12-10, not re-read at each run's commit. The openbudget run (created 2026-12-10 04:34Z, commit `273713f`) predates #140 (429e6ba, 08:05Z): then `release` ran only `Remove agent-working`, and read only `gate` outputs (`number` was populated). In the cancel-during-session runs, `publish` read populated `gate` outputs (`number`, `head_sha`). Since #140, `release` also has two steps gated on `needs.implement.outputs.setup-outcome == 'failure'`; no run has shown that output reading `failure`. Not observed in a called workflow: an upstream job that hits `timeout-minutes`, one whose session step fails (rather than a setup step) while a downstream job reads its outputs, and a failed setup step whose `setup-outcome` output (`failure`) a downstream job reads. Don't take those as covered by the plain-job table above.

**Evidence.** Re-checked with `gh api repos/<repo>/actions/runs/<id>/jobs` (job and step conclusions), `gh api --allow-escape-sequences repos/<repo>/actions/jobs/<publish job id>/logs` (the `CLAUDE_OUTCOME:` and `RESULT:` env lines) and `gh api repos/<repo>/check-runs/<review job id>/annotations` (the cancel reason).
- Cancel during the session step: runs [48492746900](https://github.com/soodoh/agent-workflows/actions/runs/48492746900) (PR #160), [48497912001](https://github.com/soodoh/agent-workflows/actions/runs/48497912001) (PR #157) and [48498179451](https://github.com/soodoh/agent-workflows/actions/runs/48498179451) (PR #128). The `Review` step's conclusion was `cancelled` and `CLAUDE_OUTCOME` was `cancelled` in each.
- Cancel after the session step succeeded: run [48482838389](https://github.com/soodoh/agent-workflows/actions/runs/48482838389) (PR #135). No step in `review / review` ended other than `success` or `skipped`, and `publish` logged `CLAUDE_OUTCOME: success` and a `RESULT` with `"verdict":"pass"`.
- Cancel during setup: run [48495407874](https://github.com/soodoh/agent-workflows/actions/runs/48495407874) (PR #168). `Set up the agent` was `cancelled` and `review / publish` was `skipped`.
- Failing setup step: soodoh/openbudget run [48472990687](https://github.com/soodoh/openbudget/actions/runs/48472990687). `implement / implement` failed in `Set up the agent` and `implement / release` succeeded.
- [#184](https://github.com/soodoh/agent-workflows/issues/184), the triage brief that collected these runs.

## Rootless Docker after root is dropped

**Fact.** On the hosted Ubuntu images, rootless Docker can run as `runner` after [PR #114](https://github.com/soodoh/agent-workflows/pull/114)'s `drop-root.sh` has removed root. That script raises `ptrace_scope` to at least 1, discards core dumps, stops the rootful daemon and makes its socket `root:root 600`, and deletes the `NOPASSWD` sudoers drop-ins. Rootless Docker needs root once beforehand, to extract the rootless extras with `rootlesskit` at `/usr/bin/rootlesskit`. That path is the narrowest fix: the image's own AppArmor profile covers it, so no AppArmor or sysctl setting changes. Sessions then get `docker run` and `docker build`, and the probe found no route to root or to the runner worker's memory.

| Question | `ubuntu-24.04` | `ubuntu-latest` (26.04) |
| --- | --- | --- |
| `dockerd-rootless.sh`, `dockerd-rootless-setuptool.sh`, `rootlesskit` | missing. No Docker apt source, so `docker-ce-rootless-extras` has no apt candidate | same |
| Installing them: the static `docker-rootless-extras-<dockerd version>.tgz` from `download.docker.com`, extracted as root | 0.3s (28.0.4, rootlesskit 2.3.4) | 0.1–0.2s (29.4.2, rootlesskit 2.3.6) |
| `newuidmap`/`newgidmap` (`uidmap`), `slirp4netns`, `pasta`; `/etc/subuid` and `/etc/subgid`; `/run/user/1001` | all present: `runner:165536:65536`, `/run/user/1001` is `runner 700`, `systemctl --user` is running | same |
| `kernel.apparmor_restrict_unprivileged_userns` | 1 | 1 (`..._unconfined` also 1) |
| `kernel.unprivileged_userns_clone`; `kernel.yama.ptrace_scope` | 1; 1 | 1; 1 |
| `unshare -Ur` as `runner` | fails (`write failed /proc/self/uid_map`) | same |
| `dockerd-rootless.sh` as `runner`, rootlesskit in `/usr/local/bin` | fails: `fork/exec /proc/self/exe: operation not permitted` | same |
| same, with rootlesskit installed at `/usr/bin/rootlesskit` | starts in 1.1s under the image's own `/etc/apparmor.d/rootlesskit` (below). `unshare -Ur` still fails | same |
| same, with a new profile (below) for `/usr/local/bin/rootlesskit` | starts | starts |
| same, with the global `kernel.apparmor_restrict_unprivileged_userns=0` | starts, and `unshare -Urm` then works for every process | same |

The image's own `/etc/apparmor.d/rootlesskit`, comments and blank lines left out. On `ubuntu-24.04`:

```
abi <abi/4.0>,
include <tunables/global>
profile rootlesskit /usr/bin/rootlesskit flags=(unconfined) {
  userns,
  include if exists <local/rootlesskit>
}
```

On `ubuntu-latest` (26.04), the same with `abi <abi/5.0>,` and an extra `@{exec_path} mr,` rule. The probe's own profile, which also worked on both images:

```
abi <abi/4.0>,
include <tunables/global>

profile probe-163-rootlesskit /usr/local/bin/rootlesskit flags=(unconfined) {
  userns,

  include if exists <local/probe-163-rootlesskit>
}
```

With rootlesskit at `/usr/bin/rootlesskit`, the session can run any command under `rootlesskit` and get a user namespace with full capabilities in it: `rootlesskit sh -c 'mount -t tmpfs none /mnt'` works as `runner`. Rootless Docker needs that by design. It is the same kernel surface the sysctl opens, reached through one binary rather than through `unshare`.

The escape attempts ran as `runner` after the four `drop-root.sh` steps, with `DOCKER_HOST=unix:///run/user/1001/docker.sock`. Every attempt was the same on both images, under both the sysctl fix (first run) and the `/usr/bin/rootlesskit` fix (second run):

| Attempt | Worker `/proc/<pid>/mem` | Host root |
| --- | --- | --- |
| `sudo -n true`; `docker -H unix:///var/run/docker.sock ps` | n/a | both fail (the socket is `root:root 600`) |
| `docker run --rm ubuntu:24.04 true`, `docker build`, `docker run` with network | n/a | work |
| `docker run`, `--privileged`, `--cap-add=ALL` | worker not visible (own pid namespace) | writing `core_pattern` or `yama/ptrace_scope` fails; with `--privileged`, reading the block devices returns 0 bytes and mounting them fails |
| `--pid=host`, with and without `--privileged` | worker visible; `maps` unreadable, `open` fails, 0 bytes | `nsenter -t <worker or 1> -a` fails (`stat of /proc/<pid>/ns/user: Permission denied`); `nsenter -m` and `-p` fail |
| `-v /proc:/hostproc`, with and without `--privileged` | `open` fails, 0 bytes | n/a |
| `-v /:/host`, with and without `--privileged` | n/a | `/etc/shadow` reads 0 bytes; writing to `sudoers.d` fails. Writes to `/host/etc` and `/host/usr/local/bin` "succeed" but give nothing `runner` lacks (see below) |
| `-v /var/run/docker.sock:/var/run/docker.sock` | n/a | `docker ps` on it fails |
| all of the above at once, plus `seccomp=unconfined`, `apparmor=unconfined`; and `--userns=host --privileged --pid=host` | `open` fails, 0 bytes | as above |
| another user's process from inside the container (`systemd-journald` as root, `systemd-resolved` as `systemd-resolve`), through `--pid=host` and `/hostproc` | `open` fails, 0 bytes | n/a |
| `unshare -Ur` outside Docker | with the sysctl at 0: `open` fails, 0 bytes; with it at 1: `unshare` fails | `touch /etc/…`, writing `core_pattern`, `sudo -n true`, `nsenter -t 1 -m` all fail |
| host after all attempts | `runner` still can't `open` the worker's `mem` | `sudo -n true` fails; `core_pattern` is still `\|/bin/false`, `ptrace_scope` 1 |

Two writes through `-v /:/host` look like host root but aren't:
- A new file in `/host/etc` lands in rootlesskit's `--copy-up=/etc` tmpfs, not on the host. `/host/etc` is `tmpfs` inside the container, and the host's `/etc` stays unchanged.
- A file in `/host/usr/local/bin` lands on the host, owned by `runner`. The image makes `/usr/local/bin` `root:root 777`, so `runner` can write there without Docker too.

Container root writes into `runner`'s home as `runner`.

openfit's visual suites pass under the rootless daemon, so it renders the same pixels as CI's rootful Docker. At openfit `2289084`, in compare mode, `apps/openfit/scripts/visual-test.sh components` passed 11 tests, and `visual-test.sh app` passed 24 and skipped 16. These are the same counts as that commit's CI run. The base image was `mcr.microsoft.com/playwright@sha256:3f936b2fe433744e8e63bb238a2659b9eb1fdd201d7aa65e4c43f2a84726f97c`, with Google Chrome for Testing 159.0.8154.6. Rootful Docker on the same image pulled the same digest and Chromium version. The CI log prints neither the digest nor the Chromium version, but CI builds from the same digest-pinned `Dockerfile.visual`.

**Conditions.** Hosted runners, runner 2.338.2. `ubuntu-24.04` was image 20261129.29.1 with kernel 7.0.0-1018-aws. `ubuntu-latest` was `ubuntu-26.04` image 20261207.23.1 with kernel 7.0.0-1024-azure (first run), and 20261129.15.1 with 7.0.0-1020-azure (second run). Before the probe changed anything, all three image versions had `kernel.apparmor_restrict_unprivileged_userns` 1, `kernel.unprivileged_userns_clone` 1 and `kernel.yama.ptrace_scope` 1. `drop-root.sh` and `lib/common.sh` came from PR #114's head, commit `5637b1d`, and ran unchanged. The rootless pieces were set up as root before the drop, and the daemon was started as `runner` after it, using `dockerd-rootless.sh` directly with `XDG_RUNTIME_DIR=/run/user/1001`, slirp4netns networking and the systemd cgroup driver. The probe ran `on: push` to a throwaway `agent/163-probe` branch, since deleted, with `permissions: {}` and no secrets. It never printed memory contents, only whether `open` worked and how many bytes one page read returned.

**Evidence.**
- [Probe run 48493489413](https://github.com/soodoh/agent-workflows/actions/runs/48493489413) (session fix: the sysctl; visual suites; rootful control).
- [Probe run 48494304581](https://github.com/soodoh/agent-workflows/actions/runs/48494304581) (each AppArmor option; session fix: rootlesskit at `/usr/bin/rootlesskit`; why the `/etc` and `/usr/local/bin` writes succeed; visual suites).
- [PR #168 body](https://github.com/soodoh/agent-workflows/pull/168), the Evidence section.
- openfit [CI run 48489760758](https://github.com/soodoh/openfit/actions/runs/48489760758) (`Visual / components`, `Visual / app` at `2289084`).

**Shipped scripts.** The scripts PR #114 ships, `drop-root.sh` (which installs the extras) and then `rootless-docker.sh`, ran in that PR's fix session on `ubuntu-26.04` image 20261207.23.1, kernel 7.0.0-1024-azure, Docker 29.4.2. The install took 0.3s and the daemon answered in under 1s, with the systemd cgroup driver and the `rootless` security option. Then, as `runner`: `sudo -n true`, `docker -H unix:///var/run/docker.sock ps` and `unshare -Ur true` failed, `rootlesskit true` worked, `docker run` and `docker build` on a pinned `busybox` worked, and the runner worker's `/proc/<pid>/mem` could not be opened. Evidence: [fix run 48499063039](https://github.com/soodoh/agent-workflows/actions/runs/48499063039) and its run notes on PR #114.

## `$GITHUB_ENV` reaches post steps, and root is removable mid-job

**Fact.**

| Check | Result |
| --- | --- |
| `LD_PRELOAD` written to `$GITHUB_ENV` in a step, then a node action's post step (`actions/checkout`) | the library loads into the post step's `node` (`/opt/runner-cache/externals/node24/bin/node`) and every process it starts. The runner only refuses `NODE_OPTIONS` |
| A composite action whose first step sets an output and whose second step fails | the caller's `if: always()` step still reads the output; the composite's outcome is `failure` |
| Before the drop: root (`sudo dd`) reads a mapped page of `/proc/<Runner.Worker pid>/mem` | succeeds: with root, a step can read the worker's memory |
| Before the drop: `runner` opens `/proc/<Runner.Worker pid>/mem` | fails (`ptrace_scope` 1; the worker is the step's ancestor) |
| After `scripts/drop-root.sh`: `sudo -n true` | fails, in that step and in later steps |
| `docker ps` (the user keeps GID 112, `docker`) | fails: the daemon is stopped and the socket is `root:root 600` |
| reading a mapped page of `/proc/<Runner.Worker pid>/mem`, as `runner` or through `sudo -n` | fails. Test the `open`: reading offset 0 always fails, because address 0 is unmapped |
| reading `/proc/<Runner.Worker pid>/environ` | succeeds: Yama only blocks attach-mode access. It held the image's environment, with no variable named like a key, secret, token or password |
| `systemd-run --wait true`, `pkexec true`, `su -c true` | fail |
| `sudo apt-get install` in a step before the drop | succeeds |

**Conditions.** `ubuntu-latest` hosted runner, runner 2.338.2, `on: push` to a throwaway `agent/43-probe` branch (since deleted), `permissions: {}`, no secrets. `runner` had `NOPASSWD:ALL` in `/etc/sudoers.d/runner`, and `/etc/sudoers.d/90-cloud-init-users` granted it to `packer`; `drop-root.sh` removed both, since it deletes every drop-in with a `NOPASSWD` rule, whoever it names.

**Evidence.**
- [Probe run 48472942569](https://github.com/soodoh/agent-workflows/actions/runs/48472942569) (jobs `ld-preload`, `composite-output`, `drop-root`).
- [Probe run 48473562528](https://github.com/soodoh/agent-workflows/actions/runs/48473562528) (worker memory before and after the drop, sudoers contents).
- [PR #114 body](https://github.com/soodoh/agent-workflows/pull/114), the Evidence section.

## The runner install after root is dropped

**Fact.** The session's user, `runner`, can change the code the runner worker loads later in the job, and can swap the whole install. `scripts/drop-root.sh` locks it (see [`scripts/lib/runner-lock.sh`](../../scripts/lib/runner-lock.sh)), and the job then runs and reports as before.

| Check | Before the lock | After the lock |
| --- | --- | --- |
| Where the worker loads from and what it starts | `/proc/<Runner.Worker pid>/exe` is `~/actions-runner/cached/2.338.2/bin/Runner.Worker`. `externals` there is a symlink to `/opt/runner-cache/externals`, and every JS main and post step (`actions/checkout`, the probe's own action) ran `/opt/runner-cache/externals/node24/bin/node` | the same paths |
| Ownership up the two paths | `bin/`, the install, `cached/`, `~/actions-runner` and `~` are `runner:runner`; `/home` is `root:root 755`. `externals` is `runner:runner 777`; `/opt/runner-cache` and `/opt` are `root:root 777` | both trees and their lock points are `root:root` without group or other write, except `_diag` |
| Overwrite a `bin/*.dll` the worker hadn't loaded (`Apache.Arrow.dll`), then restore it | works | `Read-only file system` |
| Create a file in, or open for writing a file in, `bin/` and each `externals/node*/bin/` (including `node` itself) | works | fails |
| The same through `/proc/<Runner.Worker pid>/cwd`, which is the worker's `bin/` on the original mount | works | `Permission denied` (root ownership; the read-only mount doesn't cover this path) |
| Rename `bin`, the install, `cached`, `externals` and each `node*/bin` | works (undone) | `Read-only file system` |
| Rename the lock points `~/actions-runner` and `/opt/runner-cache` | works (undone) | `Device or resource busy` |
| Rename `~`, `/home` and `/opt` | not tried (the parents `/home` and `/` are `root:root 755`) | `Permission denied` |
| `fuse-overlayfs` (through setuid-root `/usr/bin/fusermount3`) mounted over a `runner`-owned directory in `~` | works. A FUSE mount over `~` hides every mount below it, so it would replace `~/actions-runner` | fails: `drop-root.sh` removes the setuid bit |
| Setuid-root FUSE helpers in `/usr/bin` | `fusermount3` on both images, `ntfs-3g` on `ubuntu-latest` | none |
| `.credentials`, `.runner`, `.agent` (no `.credentials_rsaparams` on either image) | `runner:runner 644` | `root:root 600`, still so in the last post step |
| `_diag` | writable | writable (a read-write bind mount on top); the probe created a file there |
| Later JS step (`actions/checkout`), every post step, a deliberate failing step | n/a | all ran; the jobs ended `success`, or `failure` with the failing step marked, and their logs are complete through `Complete job` |

Assemblies the worker maps late: in a job that started with 93 to 95 of the 213 `bin/*.dll` mapped, a poller that read `/proc/<Runner.Worker pid>/maps` every 0.2 s from the first `run:` step to the last post step saw one more: `System.Net.Quic.dll`, in three of the four jobs (success and failure). Nothing after the last post step was observed, and a cancelled job wasn't tried.

The read-only bind mounts are `shared:1` like `/`, so the read-write `_diag` mount also propagates a read-only copy of `_diag` onto `/` at the same path, under the `~/actions-runner` mount. Path lookups from `/` reach the read-write copy.

**Conditions.** Probe on `ubuntu-latest` (26.04) and `ubuntu-24.04`, runner 2.338.2, with `on: push` to a throwaway `agent/113-probe` branch (since deleted), `permissions: {}`, no secrets, and a `fail` matrix of `false` and `true`. It ran PR #226's `drop-root.sh` after the "before" checks. Also checked by hand as `runner` on PR #226's implement runner, and again on its fix [run 48521297740](https://github.com/soodoh/agent-workflows/actions/runs/48521297740) (`ubuntu-latest` 26.04, after #114's drop, setuid bits still set): `ntfs-3g` mounted an 8 MB NTFS image file as `runner`; `fuse-overlayfs` over root-owned `/opt/primer` (mode 777) failed with `Permission denied`, so a mount point `runner` can write but doesn't own is refused; an outer `fuse-overlayfs` mount hid a FUSE mount below it; `externals/node24`, its `bin/` and `bin/node` were `runner:runner 777`; and `getfacl` showed an ACL on `/opt/runner-cache` giving `runner` rwx, also as default (`/opt` has only the default entry).

Not covered: each probe job ran for under 20 seconds, so nothing yet shows the listener or worker never re-reads the credential files, now `root:root 600`, later in a long job. The probe also didn't start rootless Docker after the lock. The after-merge smoke and the first long agent runs are the first checks of both ([#225](https://github.com/soodoh/agent-workflows/issues/225)). A full `find / -xdev` for setuid files took over two minutes on a fresh runner, so `runner-lock.sh` looks only in `/usr/bin`, `/usr/sbin`, `/usr/local/bin` and `/usr/local/sbin`.

**Evidence.**
- [Probe run 48518217395](https://github.com/soodoh/agent-workflows/actions/runs/48518217395): steps `(b) before the lock`, `drop-root.sh` and `(c) after the lock`, then the probe action's post step for the late loads, credential modes and mounts.
- [Probe run 48517458193](https://github.com/soodoh/agent-workflows/actions/runs/48517458193): the first run, which stopped in its first step but logged the ancestor modes, the credential files and the setuid helpers before the lock.
- [PR #226 body](https://github.com/soodoh/agent-workflows/pull/226), the Evidence section: the commands and output of the hand checks above.

## A job that never got a runner

**Fact.** In the jobs of a workflow run attempt (`GET /repos/{owner}/{repo}/actions/runs/{run_id}/attempts/{attempt_number}/jobs`), a job that no runner picked up before it was cancelled has `conclusion: "cancelled"`, `runner_name: ""`, `runner_id: 0` and an empty `steps` array. The run's own conclusion is `failure`, not `cancelled`. On a re-run of the failed jobs, the next attempt's jobs list includes the jobs that passed in the earlier attempt as well, with their earlier conclusion.

**Conditions.** One job (`test (macOS bash 3.2)`, `runs-on: macos-latest`, `timeout-minutes: 15` at the time; #265 has since raised it to 30) was cancelled after 15 minutes waiting for a runner, while the run's other jobs passed. That the job timeout counts the queue wait is inferred (#263), not established.

**Evidence.** Read with `gh api repos/soodoh/agent-workflows/actions/runs/48529840161/attempts/1/jobs` and `.../attempts/2/jobs` while implementing [#262](https://github.com/soodoh/agent-workflows/issues/262) on 2026-12-10: run [48529840161](https://github.com/soodoh/agent-workflows/actions/runs/48529840161) (PR #251). Runs 48525343637 and 48524067832, listed in #262, showed the same job shape.
