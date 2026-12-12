# Local Issue Tracker Patterns in Multica and Paperclip

> **Ticket**: [soodoh/agent-workflows#277](https://github.com/soodoh/agent-workflows/issues/277) (Map [#274](https://github.com/soodoh/agent-workflows/issues/274))
> **Scope**: Primary-source analysis of built-in local issue tracking in **Paperclip** (`paperclipai/paperclip`) and **Multica** (`multica-ai/multica`), and translation of their concrete data-model and UX patterns into a Rust-backed built-in tracker sharing one clean abstraction with **GitHub Issues**, **Linear**, and **Jira**.

---

## 1. Executive Summary

Both **Paperclip** and **Multica** treat issues as the shared state machine where humans and coding **Harnesses** coordinate, and both evolved through real-world production friction toward remarkably convergent primitives—while diverging sharply in storage ergonomics, claiming mechanics, and human-attention UX:

1. **Separate "is this accepted work?" from "how far along is this work?"**: Multica explicitly migrated Triage *off* `issue.status` onto an orthogonal `issue.triage_state` column ([`483_issue_triage_state.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/483_issue_triage_state.up.sql)) after scattered `<> 'triage'` checks polluted every status query. Meanwhile, both trackers keep a small canonical lifecycle vocabulary (**4 categories** in Multica: `unstarted`, `started`, `done`, `closed`; **7 statuses** in Paperclip) so custom or external statuses map deterministically to machine behavior.
2. **Keep the tracker portable; keep execution leases and attention state in the daemon**: Paperclip's fenced TTL leases (`claim_epoch`, `claim_token_hash`, `claim_lease_expires_at`, 3-attempt poison-pill circuit breaker) and interactive confirmation cards (`issue_thread_interactions`) live directly in its PostgreSQL tables, which cannot exist natively in GitHub Issues, Linear, or Jira. For `agent-workflows`, the **Tracker** abstraction should stay thin (issues, hierarchy, `blocks` DAG, labels, comments, lifecycle/triage mapping, event feed) while the Rust daemon owns **execution leases, attempt budgets, structured human prompts, and the unified Attention Queue** in local SQLite—projecting state transitions and human-readable prompts to whichever tracker a project uses.
3. **Unify manual blockers and staged sub-issues under one DAG invariant**: Both systems model blocking as directed `blocks` edges with cycle rejection, and Multica goes further by unifying explicit `issue_blocker` edges with 1-based sibling `stage` barriers in a single `effective_issue_blocker` view while forbidding parent/descendant cycles ([`746_issue_blocker_rules.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/746_issue_blocker_rules.up.sql)). Paperclip adds a crucial anti-loop rule: an agent self-blocking an issue does **not** trigger an immediate dependency re-wake even if all recorded blockers are closed ([`doc/dependency-wake-recovery.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/dependency-wake-recovery.md)).
4. **Human attention needs explicit "Why me?" routing and noise hygiene**: Paperclip's unified Attention Queue aggregates approvals, structured questions, blockers, failed runs, and budget stops with explicit audience reasons (`addressee`, `reviewer`, `project_owner`, `escalation_owner`, `budget_owner`) and auditable decision receipts. Multica complements this with quiet defaults (status churn and intermediate agent handoffs muted by default), bystander tiers, smart snooze-waking (only direct requests break snooze), and auto-archive when the human acts on an issue.
5. **Local-first storage & UX gap**: Paperclip achieves zero-config local startup via embedded PostgreSQL (`~/.paperclip/instances/default/db/`), whereas Multica requires Docker Compose + PostgreSQL 17. **Neither ships a TUI**—both pair a CLI with a Web UI (plus Electron desktop in Multica). A single Rust binary using embedded **SQLite (WAL + FTS5)** with a typed daemon protocol gives `agent-workflows` true zero-dependency local-first operation across CLI, TUI, and optional Web UI.

---

## 2. Primary Sources Inspected

All claims about Paperclip and Multica are verified directly against source code and first-party documentation at the following commits:

| Source | Reference / Pinned Commit | Key Artifacts Inspected |
| :--- | :--- | :--- |
| **Paperclip** | [`paperclipai/paperclip`](https://github.com/paperclipai/paperclip) @ [`dcdccc1`](https://github.com/paperclipai/paperclip/commit/dcdccc1b058f3ef17916ab54f1f3632b88def9ea) | `packages/db/src/schema/*`, `packages/shared/src/{constants,attention-audience,unified-labels,types/attention}.ts`, `server/src/services/{headless-task-dependencies,issue-dependency-wakeups,attention-source-lanes}.ts`, `doc/{DATABASE,TASKS,CHANNELS-AND-QUEUES,CLI,dependency-wake-recovery}.md` |
| **Multica** | [`multica-ai/multica`](https://github.com/multica-ai/multica) @ [`d6acf71`](https://github.com/multica-ai/multica/commit/d6acf71909f4e7c69940141542e98b601f2d87a9) | `server/migrations/{001,015,017,020,034,069,123,128,162,191,239,332,339,469,483,573,743,746,762}_*.up.sql`, `server/internal/{issuestatus,issueworkflow,inbox,dispatch,handler/issue_blocker.go,handler/issue_triage_guard.go}`, `CLI_AND_DAEMON.md`, `SELF_HOSTING.md`, `apps/{web,desktop}/package.json` |
| **GitHub Issues** | [GitHub REST API Docs](https://docs.github.com/en/rest/issues) | Issues, [Sub-issues](https://docs.github.com/en/rest/issues/sub-issues), [Issue Dependencies](https://docs.github.com/en/rest/issues/issue-dependencies), [Webhook `issue_dependencies`](https://docs.github.com/en/webhooks/webhook-events-and-payloads#issue_dependencies), and repo conventions in [`docs/agents/issue-tracker.md`](../agents/issue-tracker.md) |
| **Linear** | [Linear GraphQL API](https://developers.linear.app/docs/graphql/working-with-the-graphql-api) | `WorkflowState` (`triage`, `backlog`, `unstarted`, `started`, `completed`, `canceled`), `IssueRelation` (`blocks`, `duplicate`, `related`), parent/sub-issues, webhooks |
| **Jira Cloud** | [Jira Cloud REST API v3](https://developer.atlassian.com/cloud/jira/platform/rest/v3/intro/) | `statusCategory` (`new`, `indeterminate`, `done`), `issueLink` (`Blocks`), `subtasks` via `parent` field, ADF comment format, JQL-scoped webhooks |

---

## 3. Side-by-Side Comparison: Paperclip vs. Multica

| Dimension | Paperclip (`paperclipai/paperclip`) | Multica (`multica-ai/multica`) |
| :--- | :--- | :--- |
| **Runtime & Storage** | Node.js/TypeScript server + Drizzle ORM + **PostgreSQL** (`pg_trgm` GIN search). Zero-config **embedded PostgreSQL** at `~/.paperclip/instances/default/db/` when `DATABASE_URL` is unset ([`doc/DATABASE.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/DATABASE.md)). | Go server (`pgx` + `sqlc`) + **PostgreSQL 17** (`pgcrypto` + `pg_trgm`). Self-hosted via **Docker Compose**; no embedded DB ([`SELF_HOSTING.md`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/SELF_HOSTING.md)). |
| **Top-Level Hierarchy** | `Company` (prefix/counter, budgets, default decision owner) → `Project` (repo/workspace/env/secrets, `leadAgentId`, `decisionOwnerUserId`) + `ProjectWorkspace` (local path / git repo URL / ref) + `Goal` (M:N via `project_goals`). Orthogonal slash-path **`Channel`** streams for lightweight queues ([`projects.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/projects.ts), [`doc/CHANNELS-AND-QUEUES.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/CHANNELS-AND-QUEUES.md)). | `Workspace` (prefix/counter, repos, members, agents) → `Project` (`title`, `status`, `lead_type`/`lead_id`, optional `workflow_id`) → `Issue` ([`034_projects.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/034_projects.up.sql), [`573_issue_workflow.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/573_issue_workflow.up.sql)). |
| **Human Identifiers** | `{company.issuePrefix}-{issueNumber}` (e.g., `PAP-142`), company-scoped counter, unique `identifier` index ([`companies.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/companies.ts), [`issues.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/issues.ts)). | `{workspace.issue_prefix}-{issue.number}` (e.g., `MUL-1234`), workspace-scoped counter with `UNIQUE(workspace_id, number)` ([`020_issue_number.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/020_issue_number.up.sql)). |
| **Workflow Statuses** | **7 fixed statuses**: `backlog`, `todo`, `in_progress`, `in_review`, `done`, `blocked`, `cancelled` (+ read-only display status `monitoring`). *(Note: per-team custom `workflow_states` appear in roadmap [`doc/TASKS.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/TASKS.md), not in `packages/db/src/schema/`.)* ([`constants.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/shared/src/constants.ts)). | **7 built-in statuses** (`backlog`, `todo`, `in_progress`, `in_review`, `blocked`, `done`, `cancelled`) + **custom workspace statuses** in `issue_status`, each pinned to **4 lifecycle categories** (`unstarted`, `started`, `done`, `closed`). Projects optionally pick an ordered **`issue_workflow`** with per-step handoff handlers ([`332_issue_status.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/332_issue_status.up.sql), [`469_issue_status_lifecycle_categories.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/469_issue_status_lifecycle_categories.up.sql), [`issueworkflow.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/issueworkflow/issueworkflow.go)). |
| **Triage Model** | No dedicated triage status; uses `backlog` / `scope='channel'` / untrusted-ingress flags (`source_trust`) + `kv_labels` CAS for custom triage states ([`issues.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/issues.ts), [`doc/CHANNELS-AND-QUEUES.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/CHANNELS-AND-QUEUES.md)). | Orthogonal **`issue.triage_state`** (`NULL` or `'pending'`), deliberately separated from `status`. While in Triage, status/project/assignee/labels are proposals, agents do not auto-run (`issue_in_triage`), and `parent_issue_id` is write-locked ([`483_issue_triage_state.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/483_issue_triage_state.up.sql), [`issue_triage_guard.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/handler/issue_triage_guard.go)). |
| **Sub-Issues** | Single `parent_id` self-FK on `issues`. Agents are depth-capped at **`MAX_AGENT_TASK_HIERARCHY_DEPTH = 2`** (root + 1 child level; deeper requests reparent as sibling instead of failing); humans are uncapped ([`constants.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/shared/src/constants.ts)). | Single `parent_issue_id` self-FK + 1-based **`stage`** integer for ordered sibling barrier groups (children in stage `N+1` are implicitly blocked by stage `N`; parent wakes only when a stage barrier closes) ([`123_issue_stage.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/123_issue_stage.up.sql)). |
| **Blocking Dependencies** | `issue_relations` table with directed `type = 'blocks'` (`issue_id` blocks `related_issue_id`). Application-level BFS cycle check ([`headless-task-dependencies.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/server/src/services/headless-task-dependencies.ts)). Digest-deduped dependency wakeups + self-block anti-loop protection ([`issue-dependency-wakeups.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/server/src/services/issue-dependency-wakeups.ts)). | Dedicated `issue_blocker` table + **`effective_issue_blocker`** view unifying manual edges and `stage` barriers. **PostgreSQL triggers** reject cycles *and* parent/descendant blocking and atomically arm blocker wakeups ([`743_issue_blocker.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/743_issue_blocker.up.sql), [`746_issue_blocker_rules.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/746_issue_blocker_rules.up.sql)). |
| **Labels & Properties** | Dual system: company color catalog (`labels` + `issue_labels`) **plus** GIN-indexed JSONB **`kv_labels`** (`key=value`) with atomic SQL Compare-And-Swap (`--if` / `--if-unset`) and reserved `paperclip.*` prefix ([`labels.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/labels.ts), [`unified-labels.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/shared/src/unified-labels.ts)). | Multi-resource label catalog (`issue_label` with `resource_type IN ('issue','agent','skill')`) **plus** typed **`issue_property`** definitions (`text`, `number`, `select`, `multi_select`, `date`, `checkbox`, `url`) stored in UUID-keyed JSONB `issue.properties` (16 KB cap) ([`162_resource_labels.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/162_resource_labels.up.sql), [`191_issue_properties.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/191_issue_properties.up.sql)). |
| **Assignment & Claiming** | Dual-column (`assignee_agent_id` vs `assignee_user_id`) **plus** pull-pool **fenced TTL leases** (`FOR UPDATE SKIP LOCKED`, `claim_epoch`, `claim_token_hash`, 5m default TTL, sleep-aware exact-expiry timer, 3-attempt poison-pill circuit breaker → `blocked`) ([`issues.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/issues.ts), [`doc/CHANNELS-AND-QUEUES.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/CHANNELS-AND-QUEUES.md)). | Polymorphic `(assignee_type, assignee_id)` supporting `'member'`, `'agent'`, and `'squad'`. Separate **`agent_task_queue`** table with lease/retry, comment coalescing, deferred/escalation tasks, and workflow-step auto-handoff ([`001_init.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/001_init.up.sql), [`128_comment_routing_escalation.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/128_comment_routing_escalation.up.sql)). |
| **Comments & Threads** | Flat per-issue `issue_comments` with `author_type` (`user`, `agent`, `system`), `client_request_id` idempotency, soft-delete, `source_trust`, `kv_labels`, versioned `schema_blocks`, and sibling `issue_thread_interactions` cards ([`issue_comments.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/issue_comments.ts), [`issue_thread_interactions.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/issue_thread_interactions.ts)). | Threaded `comment` (`parent_id` self-FK + `resolved_at`), `author_type` (`member`, `agent`, `system`), `quick_action_id` audit marker, reactions, and `issue_subscriber` notification table ([`017_comment_parent_id.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/017_comment_parent_id.up.sql), [`069_comment_resolved_at.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/069_comment_resolved_at.up.sql), [`239_comment_quick_action.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/239_comment_quick_action.up.sql)). |
| **Human-in-the-Loop Queue** | **Unified Attention Feed ("What Needs Me")** + `decision_queues` + `approvals` + `issue_thread_interactions` with explicit `resolver_policy` (`anyone`/`not_creator`/`human_only`), `"Why me?"` audience attribution, staleness chips, dismissals/snoozes, and Decision History receipts ([`types/attention.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/shared/src/types/attention.ts), [`attention-audience.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/shared/src/attention-audience.ts)). | Per-recipient **`inbox_item`** with `severity` (`action_required`, `attention`, `info`), preference groups (status churn & intermediate squad handoffs muted by default), bystander delivery tiers (`all`, `key_updates`, `delegated`), smart snooze-waking, and auto-archive on actor action ([`registry.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/inbox/registry.go), [`tier.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/inbox/tier.go), [`snooze.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/inbox/snooze.go), [`auto_archive.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/inbox/auto_archive.go)). |
| **Client UX Surfaces** | React Web UI + Headless CLI (`pc` / `npx paperclipai`) + TS SDK + MCP. **No TUI.** | Next.js Web Board + Electron Desktop app (bundles CLI) + Go CLI (`multica`) + Local Agent Daemon + Mobile app. **No TUI.** |

---

## 4. Deep Dive: Paperclip (`paperclipai/paperclip`)

### 4.1 Storage & Local-First Bootstrap
Paperclip is backed by PostgreSQL via Drizzle ORM (`packages/db/src/schema/`), using PostgreSQL-specific capabilities extensively: `jsonb` GIN indexes, `pg_trgm` trigram search indexes on `issues.{title,identifier,description}` and `issue_comments.body`, partial unique indexes for idempotent active-run/incident guards, and `FOR UPDATE OF i SKIP LOCKED` for pull-pool claiming ([`issues.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/issues.ts), [`doc/CHANNELS-AND-QUEUES.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/CHANNELS-AND-QUEUES.md)).

To preserve local-first onboarding despite requiring PostgreSQL, Paperclip runs an **embedded PostgreSQL instance** automatically whenever `DATABASE_URL` is unset: on first start it initializes `~/.paperclip/instances/default/db/`, creates the `paperclip` database, runs migrations, and serves requests with zero configuration. The same binary switches cleanly to local Unix-socket Postgres, Docker Postgres 17, or hosted Postgres/Supabase with `DATABASE_URL` + `DATABASE_MIGRATION_URL` ([`doc/DATABASE.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/DATABASE.md)).

### 4.2 Entities, Multi-Project Grouping & Orthogonal Channels
Paperclip separates heavy execution containers from lightweight topic queues:
- **`companies`** (`companies.ts`): Tenant/org root holding `issue_prefix` (default `PAP`), monotonic `issue_counter`, monthly spend caps, `default_decision_owner_user_id`, and `budget_owner_user_id` ([`companies.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/companies.ts)). Notably, Paperclip explicitly separates *attribution* (`default_responsible_user_id`) from *decision routing* (`default_decision_owner_user_id`) so decision ownership is deliberate placement rather than an accidental side effect of creator attribution.
- **`projects` & `project_workspaces`**: A `project` binds codebases, git authorization grants, `env` overrides, `execution_workspace_policy`, `lead_agent_id`, and `decision_owner_user_id`. A single project can have multiple `project_workspaces` (one marked `is_primary`), each pointing to a `local_path` or remote git `repo_url` + `default_ref` + `setup_command` / `cleanup_command` ([`projects.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/projects.ts), [`project_workspaces.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/project_workspaces.ts)).
- **`channels` & `issues.scope`**: Rather than forcing every coordination topic to create a heavy Project, Paperclip introduces lazy slash-path **Channels** (`deploys/prod`, `security/findings`, `build/checkout`) orthogonal to Projects. Every channel post is still an ordinary `issues` row (`scope = 'channel'`, `status = 'backlog'` for passive posts; `status = 'todo'` for queued tasks), so promoting a note into an actionable task preserves its exact identifier (`PAP-142`), labels, and comment thread ([`doc/CHANNELS-AND-QUEUES.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/CHANNELS-AND-QUEUES.md)).

### 4.3 Statuses, Assignment, Fenced TTL Leases & CAS Labels
- **Implemented Statuses**: `backlog`, `todo`, `in_progress`, `in_review`, `done`, `blocked`, `cancelled` (plus derived read-only `monitoring` display status and transition timestamps `started_at`, `completed_at`, `cancelled_at`) ([`constants.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/shared/src/constants.ts), [`issues.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/issues.ts)).
  > *Source-vs-doc note*: Paperclip's planning document [`doc/TASKS.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/TASKS.md) outlines a Linear-inspired `teams` + custom `workflow_states` + `initiatives` roadmap, but the live Drizzle schema in `packages/db/src/schema/` uses company-scoped prefixes and the 7 fixed `ISSUE_STATUSES`.
- **Push vs. Pull Exclusivity**: Paperclip allows both **named assignment** (`assignee_agent_id` or `assignee_user_id`) and **pull-pool claiming** on unassigned `todo` issues:
  - Claims lock rows via `FOR UPDATE OF i SKIP LOCKED` and mint a hashed bearer `claim_token_hash`, monotonically increasing `claim_epoch`, and `claim_lease_expires_at` (default 300s).
  - Every lease mutation (`renew`, `release`, `complete`, `fail`, `ask`, `confirm`, `block`) is fenced by `(claim_epoch, claim_token_hash)`. Stale writers receive `409 claim_lost`; laptop sleep past TTL still renews cleanly if nobody incremented `claim_epoch` yet.
  - **Sleep-aware expiry & poison-pill breaker**: A single scheduler wakes at `MIN(claim_lease_expires_at)` (zero idle polling). Expired leases requeue to `todo` until `claim_attempt_count >= maxClaimAttempts` (default 3), when the circuit breaker moves the issue to `blocked` for human triage ([`doc/CHANNELS-AND-QUEUES.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/CHANNELS-AND-QUEUES.md)).
- **Unified Labels + CAS `kv_labels`**: Paperclip bridges visual color tags (`labels` + `issue_labels`) and structured JSONB `kv_labels` (`key=value`, `paperclip.*` server-reserved namespace) with atomic Compare-And-Swap (`--if key=val --if-unset key`) returning `409 label_conflict` on race ([`unified-labels.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/shared/src/unified-labels.ts), [`doc/CHANNELS-AND-QUEUES.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/CHANNELS-AND-QUEUES.md)).

### 4.4 Sub-Issues, Blocking Dependencies & Anti-Loop Wakes
- **Sub-issues**: `issues.parent_id` self-FK. Agents are capped at `MAX_AGENT_TASK_HIERARCHY_DEPTH = 2` (root + 1 level of children); deeper agent creation requests are silently parented as siblings of the requester rather than failing, preventing runaway recursive decomposition ([`constants.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/shared/src/constants.ts)).
- **Blocking DAG**: `issue_relations` stores directed `type = 'blocks'` edges with unique `(company_id, issue_id, related_issue_id, type)`. Adding a blocker runs BFS cycle detection (`wouldIntroduceDependencyCycle`) ([`issue_relations.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/issue_relations.ts), [`headless-task-dependencies.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/server/src/services/headless-task-dependencies.ts)).
- **Deliberate-Stop Anti-Loop Protection**: Paperclip records `blocked_transition_at` and computes a digest over `(sortedBlockerIds, blockedTransitionAt)` to deduplicate `issue_blockers_resolved` wakeups. Crucially, if an assignee agent blocks its *own* task (waiting on an external human/PR action), Paperclip suppresses immediate "all blockers resolved" re-waking so the agent cannot enter an infinite block-and-wake loop ([`doc/dependency-wake-recovery.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/dependency-wake-recovery.md), [`issue-dependency-wakeups.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/server/src/services/issue-dependency-wakeups.ts)).

### 4.5 Comments, Thread Interactions & Unified Attention Queue
- **Comments + Typed Blocks**: `issue_comments` stays flat per issue (with `client_request_id` idempotency, `source_trust`, soft-delete metadata, and `no_sync` flag) and supports versioned JSON Schema `schema_blocks` alongside prose (e.g., built-in `git-commit@1`, `pull-request@1`, `test-report@1`, `finding@1`) plus completion-time `result_schema_ref` enforcement ([`issue_comments.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/issue_comments.ts), [`doc/CHANNELS-AND-QUEUES.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/CHANNELS-AND-QUEUES.md)).
- **Structured Thread Interactions (`issue_thread_interactions`)**: Instead of parsing free-text comments for human decisions, agents post structured cards (`ask_user_questions`, `request_confirmation`, `request_checkbox_confirmation`, `request_item_verdicts`, `suggest_tasks`) carrying:
  - `effective_resolver_policy`: `anyone`, `not_creator` (prevents self-approval!), or `human_only`
  - `continuation_policy`: `none`, `wake_assignee`, `wake_assignee_on_accept`, or `requeue_on_resolve` (for pool-leased workers) ([`issue_thread_interactions.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/db/src/schema/issue_thread_interactions.ts), [`constants.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/shared/src/constants.ts)).
- **Unified Attention Queue ("What Needs Me")**: `attention-source-lanes.ts` aggregates `approval`, `decision`, `issue_thread_interaction`, `blocker_attention`, `review`, `failed_run`, `budget_alert`, and `agent_error_alert` into one prioritized feed. Every card computes:
  - Explicit **"Why me?" audience reason** (`addressee`, `conversation`, `reviewer`, `assignee`, `instigator`, `requester`, `project_owner`, `escalation_owner`, `budget_owner`)
  - **Stale chips** (`issue_closed`, `aged` >30d, `decision_expiring`, `unowned` >7d)
  - **Single-verb auditable receipts** (`Approved by @…`, `Changes requested by @…`, `Transferred to @… by @…`) archived into Decision History ([`types/attention.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/shared/src/types/attention.ts), [`attention-audience.ts`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/packages/shared/src/attention-audience.ts)).

---

## 5. Deep Dive: Multica (`multica-ai/multica`)

### 5.1 Storage & Architecture
Multica runs a **Go API + WebSocket server** over **PostgreSQL 17** (`pgcrypto`, `pg_trgm`) paired with a Next.js 16 web frontend, an Electron desktop client (`apps/desktop`), and a local Go CLI/daemon (`multica`) that runs on developers' laptops to execute local agent CLIs (Claude Code, Codex, Antigravity, Cursor, etc.) and stream results back over WebSocket/HTTP ([`SELF_HOSTING.md`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/SELF_HOSTING.md), [`apps/desktop/package.json`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/apps/desktop/package.json)). Notably, Multica is **self-hostable (Docker Compose)** rather than single-binary embedded local-first.

### 5.2 Hard-Won Schema Evolutions (Migrations 001 → 790)
Multica's migration log is an unusually candid engineering record of what breaks in practice when building an agent-native tracker:

1. **Triage Moved Off `issue.status` onto Orthogonal `triage_state`** ([`483_issue_triage_state.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/483_issue_triage_state.up.sql), [`issue_triage_guard.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/handler/issue_triage_guard.go)):
   - Multica initially reserved `triage` as a status key (migration `476`), then explicitly reverted it (`490`) and added `issue.triage_state TEXT CHECK (triage_state IS NULL OR triage_state IN ('pending'))`.
   - Rationale documented verbatim in SQL: *"`status` answers 'how far along is this work'; Triage answers 'is this work at all'. Holding the second question in the first field makes every reader of `status` re-answer it, which is where the scattered `<> 'triage'` checks came from."*
   - While `triage_state = 'pending'`, `status`, `project_id`, `assignee`, `priority`, and `labels` act as the **triager's proposals**; automatic agent execution refuses with `ReasonIssueInTriage` (while explicit human `@mention` still works); and `parent_issue_id` is write-locked so unaccepted triage items cannot stall a parent's child-completion frontier ([`dispatch/reason.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/dispatch/reason.go)).

2. **Custom Statuses Consolidated into 4 Lifecycle Categories** ([`332_issue_status.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/332_issue_status.up.sql), [`469_issue_status_lifecycle_categories.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/469_issue_status_lifecycle_categories.up.sql), [`issuestatus.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/issuestatus/issuestatus.go)):
   - `issue.status` remains a stable lowercase ASCII handle (`^[a-z0-9][a-z0-9_]{0,31}$`) rather than a foreign UUID, so CLI invocations (`multica issue status MUL-42 human_review`) and built-in checks stay zero-join and readable.
   - Seven built-ins (`backlog`, `todo`, `in_progress`, `in_review`, `blocked`, `done`, `cancelled`) and all custom workspace statuses map to **4 immutable lifecycle categories**: `unstarted`, `started`, `done`, `closed`. Custom statuses inherit *only* lifecycle completion semantics, not built-in parking or review hooks.

3. **Per-Project `issue_workflow` Pipelines with Auto-Handoff** ([`573_issue_workflow.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/573_issue_workflow.up.sql), [`issueworkflow.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/issueworkflow/issueworkflow.go)):
   - Statuses remain shared workspace-wide (so cross-project views and filters keep working), while each project optionally selects a named **`issue_workflow`** defining an ordered subset of statuses (`backlog`/`todo` fixed at head; `blocked`/`done`/`cancelled` fixed at tail; `todo`/`done`/`cancelled` mandatory).
   - Each step can attach a **handoff handler** (`none`, `agent`, `squad`, `member`, `project_lead`, `creator`) plus up to 8,000 runes of step instructions. Relative handlers (`project_lead`, `creator`) let multiple projects share one workflow template. Entering `backlog`, `done`, or `cancelled` never triggers a handoff.

4. **Unified Manual Blockers + Staged Sub-Issue Barriers with DB-Enforced DAG** ([`123_issue_stage.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/123_issue_stage.up.sql), [`743_issue_blocker.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/743_issue_blocker.up.sql), [`746_issue_blocker_rules.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/746_issue_blocker_rules.up.sql), [`762_issue_blocker_stage_covers_manual.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/762_issue_blocker_stage_covers_manual.up.sql)):
   - Sub-issues share `parent_issue_id` and carry an optional 1-based `stage` integer. Siblings in stage `k` implicitly block siblings in stage `> k`, and parent notification (`children_done`) fires only when a **stage barrier closes** (preventing N wakeups for N parallel children).
   - `effective_issue_blocker` unions explicit `issue_blocker` rows (`via = 'manual'`) and dynamic sibling stage edges (`via = 'stage'`), letting stage precedence subsume redundant manual edges.
   - Recursive-CTE triggers enforce two strict invariants atomically on every insert/reparent/stage-change: **no dependency cycles** (across manual + stage edges combined) and **no ancestor/descendant blocking** (a parent and child can never block each other).

5. **Custom Typed Properties & Multi-Resource Labels**:
   - `issue_property` defines up to 20 typed custom fields per workspace (`text`, `number`, `select`, `multi_select`, `date`, `checkbox`, `url`); values live on `issue.properties` JSONB keyed by **definition UUID** so renaming a property never requires a data migration ([`191_issue_properties.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/191_issue_properties.up.sql)).
   - `issue_label` generalizes across `resource_type IN ('issue', 'agent', 'skill')` ([`162_resource_labels.up.sql`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/migrations/162_resource_labels.up.sql)).

### 5.3 Human-in-the-Loop Inbox Hygiene
Multica's `server/internal/inbox` package solves a problem most issue trackers ignore once agents become noisy: **notification fatigue**.
- **Unmutable Action-Required Events vs. Quiet Defaults** ([`inbox/registry.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/inbox/registry.go)): Blocking human actions (`app_action_requested`, `app_action_reminder`, `children_done`, `blockers_done`, `autopilot_paused`) map to an empty preference group so they can **never** be muted. Conversely, `status_changes` and intermediate `squad_handoffs` are **muted by default**; users receive only the settled turn result (`squad_result`), direct `@mentions`, and unrecovered failures.
- **Bystander Delivery Tiers** ([`inbox/tier.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/inbox/tier.go)): Passively subscribed members on someone else's issue (or another user's agent's issue) drop to `key_updates` (mentions, thread replies, handoffs) instead of `all`; issues an agent created on a member's behalf use a `delegated` tier.
- **Smart Snooze Waking** ([`inbox/snooze.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/inbox/snooze.go)): Snoozed issues only wake early on direct requests (`mentioned` via direct `@user`—*not* `@all` or `@squad`—`issue_assigned`, `task_failed`, `app_action_requested`, `children_done`, `blockers_done`).
- **Auto-Archive on Actor Action** ([`inbox/auto_archive.go`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/server/internal/inbox/auto_archive.go)): When a human completes an issue or triggers/steers an agent on it, the server automatically archives that human's own inbox notifications for that issue (failing closed if preference lookup fails, and leaving other teammates' inboxes untouched).

---

## 6. Local-First UX & Multi-Project Grouping

| Aspect | Paperclip | Multica | Implication for `agent-workflows` |
| :--- | :--- | :--- | :--- |
| **Zero-Config Local Start** | Single command boots server + embedded PostgreSQL + Web UI + CLI (`pc`). | Requires Docker Compose for Postgres + Go API + Next.js web, plus separate `multica daemon` on the host. | **Follow Paperclip's zero-config ergonomics, go further with SQLite**: a single Rust binary runs the daemon + embedded SQLite (WAL) with zero Postgres subprocess or Docker dependency for local use. |
| **CLI Ergonomics** | `pc` / `npx paperclipai` with human-readable IDs (`PAP-42`), `--wait` blocking claim loops, explicit argv-safety guidance against shell interpolation ([`doc/CLI.md`](https://github.com/paperclipai/paperclip/blob/dcdccc1b058f3ef17916ab54f1f3632b88def9ea/doc/CLI.md)). | `multica` Go CLI with `issue`, `project`, `inbox`, `workflow`, `daemon`, `runtime`, `skill` subcommands; smart HTTP stall detection (15s no-progress vs elapsed timeout) and optimistic concurrency (`--base-revision`) ([`CLI_AND_DAEMON.md`](https://github.com/multica-ai/multica/blob/d6acf71909f4e7c69940141542e98b601f2d87a9/CLI_AND_DAEMON.md)). | Adopt human-readable keys (`OPENFIT-42`, `#42`), `--json` machine output, optimistic concurrency revisions, and direct-argv safety for untrusted issue bodies. |
| **TUI** | None. | None (uses Electron desktop wrapper around Web UI). | **Differentiator for `agent-workflows`**: because our daemon exposes a typed local/remote RPC protocol, a first-class Rust **TUI** (plus CLI and optional React/Tailwind/shadcn Web UI per [#274](https://github.com/soodoh/agent-workflows/issues/274)) can render the multi-project overview, Attention Queue, and live Harness sessions over one backend. |
| **Multi-Project Grouping** | `Company` → `Projects` (binding repos/worktrees/secrets/decision owner) + cross-project `Channels` for specialist queues. | `Workspace` → `Projects` (binding repos/workflows/lead) with shared workspace status catalog so cross-project boards, saved views (`issue_view`), and global Inbox work seamlessly. | Model **`Project`** as the repo/workspace + tracker-binding + forge-binding unit, with a global **Workspace/Daemon** view aggregating all registered projects (`openfit`, `openbudget`, `openstudy`, etc.) into one unified Attention Queue and cross-project board. |

---

## 7. Translating into a Rust Built-in Tracker & Unified Cross-Tracker Abstraction

### 7.1 Core Architectural Seam: Tracker State vs. Daemon State

A fatal mistake in tracker-agnostic orchestrators is leaking **orchestrator-specific mechanics** (leases, attempt counters, interactive approval cards, snooze states, budget holds) into the external `Tracker` interface—which breaks immediately on GitHub Issues or Jira—or conversely dumbing the built-in local tracker down to the lowest common denominator.

The clean boundary splits state into **two layers**:

1. **Portable `Tracker` Layer (Shared across Local SQLite, GitHub Issues, Linear, Jira)**:
   - Projects/containers, Issues, Human-readable Keys, Title/Markdown Body
   - **Canonical 2-axis state**: 4-value `LifecycleCategory` + canonical `WorkflowTag` overlay (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `agent-working`, `agent-waiting`, `wontfix`)
   - Parent/Sub-issue hierarchy (`parent_id`), directed `blocks` DAG (`blocked_by` / `blocks`)
   - Labels (flat strings + optional `key:value` / color metadata), Priority, Assignees
   - Comments (flat chronological stream with optional `parent_comment_id`, author identity, and **edit/trust provenance**)
   - Incremental `TrackerEvent` stream (push webhooks and/or cursor/ETag polling)

2. **Daemon-Owned Coordination & Attention Layer (Always in Rust Daemon's SQLite)**:
   - **Fenced Execution Leases** (Paperclip pattern: `claim_epoch`, `lease_token`, `lease_expires_at`, `attempt_count`, poison-pill breaker → escalate to `ready-for-human`)
   - **Unified Attention Queue** (Paperclip + Multica pattern: aggregates `needs-triage`, `needs-info`, `agent-waiting`, `ready-for-human`, failed runs, budget/provider caps, stale blockers; supports `"Why me?"` attribution, smart snooze, auto-archive on operator action, and Decision History receipts)
   - **Structured Prompts / Confirmations**: Rendered natively in TUI/Web UI from daemon SQLite, and projected as structured Markdown + HTML marker comments (like current `<!-- agent:... -->` markers) onto GitHub/Linear/Jira so operators can also reply directly inside the external tracker.
   - **Anti-Loop Dependency Wake State**: Tracks `(issue_id, blocked_at, blocker_digest)` locally so agent self-blocks never loop on any tracker.

### 7.2 Cross-Tracker Mapping Matrix

| Canonical Concept | Built-in Local (SQLite) | GitHub Issues | Linear | Jira Cloud (v3) |
| :--- | :--- | :--- | :--- | :--- |
| **Project / Scope** | `projects` row (`key_prefix`, `repo_path`, `forge_cfg`) | `owner/repo` (optional Projects v2) | `Team` (key prefix) + optional `Project` | `Project` (`key`, e.g. `ENG`) |
| **Stable ID + Display Key** | UUID + `{PREFIX}-{N}` (`FIT-42`) | GraphQL `node_id` / REST numeric `id` + `#{number}` | UUID + `identifier` (`ENG-42`) | Numeric `id` + `key` (`ENG-42`) |
| **Lifecycle Category** (`Unstarted` / `Started` / `Done` / `Canceled`) | `issue_statuses.category` (`unstarted`, `started`, `done`, `canceled`) | `open` → `Unstarted` (or `Started` if `agent-working`), `closed` + `completed` → `Done`, `closed` + `not_planned` → `Canceled` | `WorkflowState.type`: `triage`/`backlog`/`unstarted` → `Unstarted`, `started` → `Started`, `completed` → `Done`, `canceled` → `Canceled` | `status.statusCategory.key`: `new` → `Unstarted`, `indeterminate` → `Started`, `done` → `Done` (resolution `Won't Do`/`Duplicate` → `Canceled`) |
| **Triage & Agent Workflow Overlay** (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `agent-working`, `agent-waiting`, `wontfix`) | First-class `triage_state` + `workflow_tag` (indexed columns, zero label clutter; also exposed as canonical tags) | **Labels** matching [`docs/agents/triage-labels.md`](../agents/triage-labels.md) + `agent-working`, `agent-waiting` | `WorkflowState.type == "triage"` ↔ `needs-triage`; remaining states mapped via configurable `WorkflowState` + `IssueLabel` table | Configurable `status` + Jira `labels` mapping (e.g., `needs-triage`, `ready-for-agent`, `ready-for-human`, `agent-waiting`) |
| **Sub-Issues** | `issues.parent_id` + optional 1-based `stage` barrier (agent depth cap = 2) | Native [Sub-issues API](https://docs.github.com/en/rest/issues/sub-issues) (`GET/POST /issues/{n}/sub_issues`, `/parent`); fallback `Part of #N` body link | Native `issue.parent` / `issue.children` | Native `fields.parent` + subtask `issuetype` (or Epic parent) |
| **Blocking Dependencies** | `issue_blockers` DAG (+ optional sibling `stage` view); SQLite trigger/tx rejects cycles & ancestor-descendant edges | Native [Issue Dependencies API](https://docs.github.com/en/rest/issues/issue-dependencies) (`/dependencies/blocked_by`, `issue_dependencies_summary.blocked_by`); fallback `Blocked by: #N` | Native `IssueRelation` (`type = "blocks"`, queried via `relations` & `inverseRelations`) | Native `issueLink` (`type.name = "Blocks"`, `outwardIssue` blocks `inwardIssue`) |
| **Labels** | `labels` + `issue_labels` (supports flat tags & `key=value` with CAS) | Repo `labels` (`name`, `color`, `description`) | Workspace/Team `IssueLabel` (supports label groups) | `fields.labels` (flat string array, no spaces) |
| **Assignee (Human vs Agent)** | `(assignee_kind: Human \| Agent \| Unassigned, assignee_id)` | Human GitHub users + Agent App bot (`AGENT_BOT_LOGIN`); unassigned pool when `ready-for-agent` | Linear `User` (human or app/agent user); unassigned pool when `ready-for-agent` | Jira `accountId` (human or service account); unassigned pool when `ready-for-agent` |
| **Comments & Trust Guardrail** | `comments` (`author_kind`, `parent_comment_id`, `resolved_at`, `edited_by`, `body_md`, `structured_blocks`) | Issue comments (flat); `author_association` + GraphQL `lastEditedBy` check (preserving [`owner-comments.sh`](../../README.md)) | `Comment` (supports `parentId` threaded replies + `resolvedAt`); Markdown body | `comment` (flat; **ADF JSON** in REST v3 — adapter converts Markdown ↔ ADF); author `accountId` check |
| **Sync / Event Ingestion** | Direct transactional event emission on SQLite commit (0 ms latency) | Webhooks (`issues`, `issue_comment`, `issue_dependencies`, `sub_issues`) + conditional `ETag`/`If-None-Match` polling | Webhooks (`Issue`, `Comment`, `IssueRelation`) + `updatedAt` cursor polling | JQL-scoped webhooks (`jira:issue_updated`, `comment_created`, `issue_link_created`) + JQL `updated >=` polling |

### 7.3 Concrete Rust `Tracker` Trait Sketch

Keeping the trait focused on **capability-advertised portable operations** lets the workflow engine run identically across all four backends without leaky `if tracker == GitHub` branches:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleCategory {
    Unstarted,
    Started,
    Done,
    Canceled,
}

/// Canonical workflow overlay preserving agent-workflows' exact state machine
/// across both label-driven trackers (GitHub) and status-driven trackers (Local/Linear/Jira).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WorkflowRole {
    NeedsTriage,
    NeedsInfo,
    ReadyForAgent,
    ReadyForHuman,
    AgentWorking,
    AgentWaiting,
    Wontfix,
}

#[derive(Clone, Debug)]
pub struct TrackerCapabilities {
    pub native_sub_issues: bool,
    pub native_blocking_edges: bool,
    pub threaded_comments: bool,
    pub custom_status_catalog: bool,
    pub atomic_cas_labels: bool,
    pub supports_webhooks: bool,
}

#[derive(Clone, Debug)]
pub struct Comment {
    pub id: CommentId,
    pub parent_id: Option<CommentId>,
    pub author_kind: ActorKind,       // Human | Agent | System
    pub author_handle: String,
    pub edited_by_other: bool,        // Preserves owner-comments.sh untrusted-edit guard
    pub body_markdown: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[async_trait]
pub trait Tracker: Send + Sync {
    fn capabilities(&self) -> TrackerCapabilities;

    async fn get_issue(&self, id: &IssueRef) -> Result<Issue>;
    async fn list_issues(&self, filter: &IssueFilter) -> Result<Vec<Issue>>;
    async fn create_issue(&self, input: CreateIssue) -> Result<Issue>;
    async fn update_issue(&self, id: &IssueRef, patch: IssuePatch) -> Result<Issue>;

    /// High-level workflow transition: each adapter translates this into its native
    /// status + label + triage_state mutations (e.g., GitHub swaps labels; Local updates
    /// indexed columns; Linear moves WorkflowState + labels).
    async fn set_workflow_role(
        &self,
        id: &IssueRef,
        add: &[WorkflowRole],
        remove: &[WorkflowRole],
    ) -> Result<()>;

    async fn transition_lifecycle(
        &self,
        id: &IssueRef,
        target: LifecycleCategory,
    ) -> Result<()>;

    async fn list_comments(&self, id: &IssueRef) -> Result<Vec<Comment>>;
    async fn post_comment(&self, id: &IssueRef, body_md: &str, parent: Option<&CommentId>) -> Result<Comment>;

    async fn add_blocker(&self, issue: &IssueRef, blocked_by: &IssueRef) -> Result<()>;
    async fn remove_blocker(&self, issue: &IssueRef, blocked_by: &IssueRef) -> Result<()>;
    async fn count_open_blockers(&self, issue: &IssueRef) -> Result<usize>;

    /// Unified incremental sync: called by the poller or webhook normalizer.
    async fn poll_events(&self, cursor: Option<&SyncCursor>) -> Result<(Vec<TrackerEvent>, SyncCursor)>;
}
```

### 7.4 Concrete SQLite Schema Blueprint for the Built-in Local Tracker

For single-operator and small-team self-hosted deployments ([#274](https://github.com/soodoh/agent-workflows/issues/274)), **embedded SQLite in WAL mode** (`PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;`) outperforms embedded PostgreSQL in binary size, startup latency, backup simplicity (single `.db` file), and operational reliability while supporting every tracker pattern we need:

- **`projects`**: `id`, `slug` (UNIQUE), `name`, `issue_prefix` (UNIQUE, e.g., `FIT`), `issue_counter` (atomic `UPDATE ... RETURNING`), `repo_path`, `tracker_kind` (`local` | `github` | `linear` | `jira`), `tracker_config_json`, `forge_kind` (`github` | `local_git`), `forge_config_json`, `workflow_id`, `auto_merge`, `created_at`, `archived_at`.
- **`issue_statuses`** *(Multica 4-category pattern)*: `id`, `project_id` (NULL = global default), `key` (`^[a-z0-9][a-z0-9_]{0,31}$`), `name`, `category` (`unstarted` | `started` | `done` | `canceled`), `color`, `position`, `is_system`.
- **`issues`** *(Multica `triage_state` + `stage` + Paperclip transition timestamps)*:
  - `id` (UUIDv7), `project_id`, `number`, `identifier` (`FIT-42`, UNIQUE), `title`, `description_md`
  - `status_key` (FK/validated against `issue_statuses`), `triage_state` (`NULL` | `'pending'` | `'needs_info'` | `'declined'`)
  - `workflow_roles_json` (or indexed join table `issue_workflow_roles(issue_id, role)` for fast `WHERE role = 'ready-for-agent'` queue queries)
  - `priority` (`urgent` | `high` | `medium` | `low` | `none`)
  - `assignee_kind` (`NULL` | `'human'` | `'agent'`), `assignee_id`
  - `parent_id` (self-FK; agent depth capped at 2), `stage` (`INTEGER CHECK (stage IS NULL OR stage >= 1)`)
  - `revision` (`INTEGER NOT NULL DEFAULT 1`, optimistic concurrency for CLI/TUI/Web edits)
  - `started_at`, `completed_at`, `canceled_at`, `created_at`, `updated_at`, `archived_at`
  - Paired with an **`issues_fts`** FTS5 virtual table for instant local full-text search across title, identifier, and description.
- **`issue_blockers`** *(Multica unified DAG pattern)*: `(issue_id, blocker_issue_id, created_at)` with `CHECK (issue_id <> blocker_issue_id)` and `PRIMARY KEY (issue_id, blocker_issue_id)`. Application transaction (under `BEGIN IMMEDIATE`) runs a recursive CTE checking both **cycle freedom** (over manual edges + sibling `stage` edges) and **no ancestor/descendant blocking** before commit.
- **`labels` & `issue_labels`**: Color tag catalog + M:N join table; optional `kv_labels` JSON column with SQLite `json_extract` CAS checks inside `BEGIN IMMEDIATE` transactions.
- **`comments`**: `id`, `issue_id`, `parent_comment_id` (optional thread reply), `author_kind` (`human` | `agent` | `system`), `author_id`, `edited_by_other` (`BOOLEAN`), `body_md`, `structured_blocks_json`, `resolved_at`, `created_at`, `updated_at`, `deleted_at`.
- **`execution_leases`** *(Daemon-owned, works for ALL trackers — Local, GitHub, Linear, Jira)*: `issue_ref` (UNIQUE for active lease), `project_id`, `stage` (`triage` | `implement` | `review` | `fix` | `to_tickets`), `claim_epoch`, `lease_token_hash`, `harness`, `route`, `session_id`, `leased_at`, `lease_expires_at`, `attempt_count`, `blocked_digest`. Implements Paperclip's fenced TTL leases, exact-deadline wakeup timer, and 2–3 attempt poison-pill escalation to `ready-for-human`.
- **`attention_items`** *(Daemon-owned, works for ALL trackers)*: `id`, `project_id`, `issue_ref`, `source_kind` (`needs_triage` | `needs_info` | `agent_waiting` | `ready_for_human` | `review_escalation` | `failed_run` | `budget_cap` | `stale_blocker`), `why_me_reason`, `severity` (`action_required` | `attention` | `info`), `prompt_payload_json` (optional structured confirmation/question choices), `status` (`open` | `resolved` | `dismissed`), `snoozed_until`, `receipt_outcome`, `resolved_by`, `resolved_at`, `created_at`.

### 7.5 Webhook + Polling Sync & Guardrail Preservation

External trackers run in two environments: **self-hosted Docker / CI** (public HTTPS endpoint available for webhooks) and **local developer laptop** (behind NAT, no public ingress).

1. **Unified Event Pipeline**: Both webhooks and incremental pollers normalize into the exact same `TrackerEvent` enum (`IssueCreated`, `IssueUpdated`, `WorkflowRoleChanged`, `LifecycleChanged`, `CommentCreated`, `BlockerResolved`). The Local SQLite tracker emits these directly in-process on commit.
2. **Adaptive Polling + ETag/Cursor**: When webhooks are disabled or unavailable (local laptop default), the daemon polls per-project using cheap conditional requests (`If-None-Match` ETag on GitHub REST, `updatedAt > cursor` on Linear GraphQL, `updated >= cursor` JQL on Jira) with backoff when idle, plus a low-frequency full-reconciliation sweep (replacing the current daily `unblock.yml` cron) to catch missed webhooks or out-of-band edits.
3. **Untrusted Comment & Decision Verification**: Mirroring `agent-workflows`' existing [`owner-comments.sh`](../../README.md) guardrail and Paperclip's `source_trust` / `resolver_policy: human_only`, every `Tracker` adapter stamps `author_kind` and `edited_by_other` on comments. Only verified human operator comments (never edited by another actor or bot) can resolve `agent-waiting` prompts or override review escalations.

### 7.6 Patterns to Adopt vs. Defer/Reject

| Adopt Now (High Leverage, Clean Fit) | Defer or Reject (Over-Scope for #274) |
| :--- | :--- |
| **Multica's orthogonal `triage_state`** + **4 lifecycle categories** (`unstarted`, `started`, `done`, `canceled`) | **Paperclip's embedded PostgreSQL binary**: heavier packaging/runtime overhead than embedded SQLite WAL for single-node/small-team scope. |
| **Multica's `issue_blockers` + sibling `stage` barrier** with cycle & ancestor/descendant DAG checks | **Paperclip's `companies` / org-chart / CEO-approval / billing-code hierarchy**: multi-tenant virtual-company complexity outside #274's single-operator / small-team tool scope. |
| **Paperclip's fenced TTL leases** (`claim_epoch`, sleep-aware exact expiry, poison-pill circuit breaker) — placed in **daemon SQLite**, not tracker schema | **Multica's multi-resource labels, `issue_property` 20-field custom-attribute builder, and Yjs/Hocuspocus live doc co-editing**: unnecessary in v1; flat/KV labels + Markdown suffice. |
| **Paperclip's self-block anti-loop guard** + **agent hierarchy depth cap (`MAX_DEPTH = 2`)** | **Paperclip's `company_schemas` immutable JSON-Schema registry**: overly complex for v1; keep structured review/prompt payloads typed in Rust. |
| **Paperclip's unified Attention Queue** (`"Why me?"`, structured resolution verbs, Decision History receipts) + **Multica's inbox hygiene** (quiet defaults, smart snooze-waking, auto-archive on operator action) | **Multica's Electron desktop wrapper**: Rust CLI + TUI + optional lightweight React/Tailwind/shadcn Web UI served by the daemon covers all surfaces cleanly. |
| **Paperclip's lazy `Channel` / stream concept** (optional future enhancement) — for v1, **`Project` + cross-project views** cover multi-repo grouping cleanly | **Full custom workflow-builder UI in v1**: ship the fixed canonical `agent-workflows` stage pipeline first, backed by the 4-category status table so custom statuses remain a clean v2 extension. |
