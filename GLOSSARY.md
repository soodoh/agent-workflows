# agent-workflows

Standalone agent workflow orchestration tool and GitHub Actions adapter that runs coding agents across local machines, self-hosted Docker, and GitHub Actions.

## Language

**Harness**:
The agent CLI runtime that executes a session (for example, `claude` or `agy`), including its invocation flags, settings, hooks, skill discovery, tool restrictions, and output format.
_Avoid_: Agent (when referring to the CLI tool), runtime, CLI tool

**Provider**:
An upstream model and quota/billing account pool (for example, `anthropic` or `antigravity`), with its own availability and usage or spend limits.
_Avoid_: Proxy, gateway, account

**Gateway**:
The API endpoint, transport layer, or **Harness**-native authentication path through which a **Harness** reaches one or more **Providers** (for example, `cliproxyapi`, a direct vendor API, or local OAuth login).
_Avoid_: Provider (when referring to the proxy or endpoint itself)

**Model Tier**:
A **Harness**-agnostic capability slot requested by a workflow stage or label (`standard` or `strong`) and resolved to a concrete model and reasoning effort for the selected **Route**.
_Avoid_: Model size, Opus/Sonnet/Haiku (when referring to stage intent rather than concrete model IDs)

**Route**:
A selectable `(Harness, Provider)` pairing in the catalog or repository configuration that maps each **Model Tier** to a concrete model and effort through a **Gateway**.
_Avoid_: Profile, preset, target

**Daemon**:
The headless long-running process that owns workflow execution, live **Harness** sessions, durable state, and the remote-capable control interface on either a local machine or a shared host.
_Avoid_: Server, backend, runner (when referring to the control-plane process)

**Operator**:
A human developer or maintainer who connects to a **Daemon** to triage work, resolve **Attention Items**, approve decisions, and steer interactive **Harness** sessions.
_Avoid_: User, admin, reviewer (when referring generally to the human operating the tool)

**Stage**:
One of the canonical agent-driven steps in the workflow pipeline (`triage`, `to-tickets`, `implement`, `review`, `fix`, `retro`), each with a defined input contract, **Model Tier**, trust boundary, and structured outcome.
_Avoid_: Workflow, job, task

**Stage Run**:
A single execution attempt of a **Stage** against an issue or **Change**, tracked from queued through leased execution to its terminal outcome.
_Avoid_: Job run, agent run, invocation

**Engine Reaction**:
A deterministic, non-LLM state-machine transition (such as `respond`, `ci-failure`, `unblock`, or `pr-closed`) that reconciles external or internal events into state updates, **Stage Runs**, or **Attention Items**.
_Avoid_: Trigger workflow, bot script, hook handler

**Change**:
A branch and diff progressing through review, fixes, and merge—represented as a pull request on a remote forge or a local git branch.
_Avoid_: PR (when referring to the forge-agnostic concept), patchset

**Automation Mode**:
The per-**Stage** policy (`auto`, `confirm`, `manual`, or `off`) governing whether a **Stage** launches unattended, pauses for **Operator** confirmation, or runs only on explicit command.
_Avoid_: Autonomy flag, approval toggle, gate setting

**Execution Lease**:
A fenced, time-bounded ownership claim held by an active **Stage Run** that prevents duplicate concurrent work on the same issue or **Change** across retries and restarts.
_Avoid_: Lock label, working flag, mutex

**Attempt Budget**:
A per-failure-class retry limit enforced by the workflow engine before escalating an issue or **Change** to **Operator** attention.
_Avoid_: Retry counter, max rounds

**Attention Item**:
An actionable entry in the **Operator**'s unified attention queue representing a pending confirmation, agent question, escalation, or infrastructure/budget halt, paired with its reason and resolution path.
_Avoid_: Notification, inbox alert, ping

**Forge**:
The git hosting and **Change** lifecycle backend (either remote GitHub pull requests or local-only git branches and merges) behind which publishing, reviews, checks, and merges operate uniformly.
_Avoid_: Git host, PR provider, VCS backend

**Verification Check**:
A deterministic, non-LLM check (such as a remote CI workflow or a **Daemon**-run local lint/test command) evaluated against a **Change**'s head commit that gates merging and triggers `ci-failure` on code failure.
_Avoid_: Local CI, test hook, build job

**Runtime**:
The host execution environment where **Stage Runs** execute (a local machine, a self-hosted Docker host, or an ephemeral GitHub Actions runner), determining the default **Isolation Profile** and host hardening rules.
_Avoid_: Environment (when referring to the execution host), platform, deployment target

**Isolation Profile**:
The execution boundary applied to a **Stage Run**—combining workspace isolation, environment scrubbing, and optional OS or container sandboxing—to separate **Harness** execution from the **Daemon**, **Operator** files, and secrets.
_Avoid_: Sandbox mode, container mode, trust level

**Protected Path**:
A repository path pattern whose modification in a **Change** always requires explicit **Operator** approval and prevents unattended auto-merge unless a deterministic exemption applies.
_Avoid_: Sensitive path, restricted file, CODEOWNERS path

**Project**:
A registered repository managed by a **Daemon**, binding its codebase, **Tracker**, **Forge**, workflow policy, and **Daemon**-side overrides.
_Avoid_: Workspace (when referring to the managed repository rather than an isolated checkout), repo config

**Daemon Profile**:
A named client-side connection entry targeting a local or remote **Daemon** with its endpoint and credential reference.
_Avoid_: Server config, connection preset, target

**Session**:
A **Daemon**-owned interactive or unattended **Harness** execution stream—bound to a **Stage Run** or launched ad hoc on a **Project**, issue, or **Change**—exposed uniformly over the **Daemon** protocol for live observation, single-driver takeover, and cold resume.
_Avoid_: Thread, chat, terminal, conversation

**Human Handoff**:
The explicit typed transition emitted when an **Operator** finishes or detaches from an interactive **Session** (`ResumeStage`, `SubmitForReview`, `ApproveAndContinue`, `HoldForHuman`, or `Abort`), returning deterministic control to the workflow engine.
_Avoid_: Detach hook, exit status, manual override

**Tracker**:
The issue tracking backend (built-in Local, GitHub Issues, Linear, or a future external system such as Jira) that stores issues, sub-issue hierarchy, blocking dependencies, comments, and workflow state behind a single canonical interface.
_Avoid_: Issue backend, ticket store, board provider

**Workflow Role**:
An orthogonal canonical triage or automation state (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `agent-working`, `agent-waiting`, `wontfix`) overlaid on an issue's lifecycle category to govern **Stage** eligibility and **Operator** handoffs across **Trackers**.
_Avoid_: Triage label (when referring to the tracker-agnostic concept), status tag, workflow flag

**Override Layer**:
The ordered hierarchy of **Daemon** and **Project** prompt and skill customizations applied on top of bundled defaults without altering locked **Stage** contracts.
_Avoid_: Prompt fork, custom templates, local patch

**Run Note**:
A concise structured record of friction, missing context, and check outcomes produced by a **Stage Run** as primary evidence for `retro`.
_Avoid_: Session log, run summary, retro comment

**Retro Proposal**:
An actionable **Attention Item** emitted by `retro` proposing a reviewable workflow or **Override Layer** improvement that requires explicit **Operator** approval before taking effect.
_Avoid_: Auto-patch, retro PR, config suggestion

**Notification Channel**:
An external outbound delivery adapter configured on a **Daemon** (such as `ntfy`, Slack, Discord, or a webhook) that pushes one-way alerts for unacknowledged **Attention Items** and **Session** prompts without replacing the **Operator**'s attention queue.
_Avoid_: Attention Item, inbox, alert queue
