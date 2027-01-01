# agent-session Documentation

Use the crate [README](../README.md) for the non-normative product overview,
common commands, and document routing. Use the documents below when operating
or integrating a specific subsystem.

## Operator runbooks

- [Session lifecycle operations](runbooks/session-lifecycle.md): sending input
  and prompt submission outcomes, active-session admission, clear and rebind,
  resume, restart, verified deletion, startup logs, retained session records, account switching,
  model settings, and secret safety.
- [Lifecycle incident evidence](runbooks/lifecycle-journal.md): bounded per-session
  lifecycle records, refusal proof steps, retention, and runtime exit observations.
- [Codex account recovery acceptance](runbooks/codex-account-recovery-acceptance.md):
  disposable-session recipes for startup recovery and an idle fixture without
  a model turn.
- [Claude account-switch refusal acceptance](runbooks/claude-switch-refusal-acceptance.md):
  credential-free acceptance against an installed runtime, with typed refusal,
  identity readback, and verified deletion.
- [Authentication quarantine fixture acceptance](runbooks/auth-quarantine-acceptance.md):
  headless Claude and Codex recovery checks using synthetic credentials, with
  repaired/admitted and unrepaired/refused outcomes. The [installed Claude
  fixture](runbooks/auth-quarantine-acceptance.md#installed-two-account-fixture)
  covers two synthetic accounts in an offline guest.
- [Native notice acceptance](runbooks/native-notice-acceptance.md): disposable
  installed-producer and history checks for Claude Code and Codex CLI.
- [Work coordination](runbooks/work-coordination.md): coordination modes,
  declared paths, authority boundaries, advisory flow, and enforce flow.
- [State retirement inventory](runbooks/state-retirement-inventory.md): read-only
  closed-ledger counts and deployment-owner evidence definitions for #3081.
- [Serve daemon operations](runbooks/serve-daemon.md): safe startup,
  authentication boundaries, HTTP session creation, restart survival, and the
  versioned `serve --config` file.
- [Operator rules file](runbooks/operator-rules.md): CLI-wide rule loading,
  validation, effective sources, and serve reload behavior.

## Stable contracts

- [Read-only lifecycle decisions v1](specs/lifecycle-decisions-v1.md) defines
  batch requests, mandatory evidence, candidate comparison and item errors.
- [Authentication alert delivery v1](specs/auth-alert-delivery-v1.md): durable
  consumer records, configured person/watchdog targets and delivery acknowledgements.
- [Authentication failover v1](specs/auth-failover-v1.md): fresh broker policy
  and capacity, fenced switching, terminal outcomes and rollback.
- [Claude auth recovery v1](specs/claude-auth-recovery-v1.md): prompt quarantine,
  published-generation prerequisites, bounded same-account stop/resume and
  unknown-effect receipts.
- [Cross-host resume proof v1](specs/resume-move-proof-v1.md): signed tickets,
  stop proofs, portable provider history, and no-writer receipts.
- [Console resume-move start v1](specs/console-resume-move-v1.md): relay
  wire contract for prepared moves, destination admission, typed refusals,
  and read-only reconciliation. Runtime support follows separately.
- [Console resume-move v1 transport supplement](specs/console-resume-move-transport-v1.md):
  discovery, delegated relay binding, and authenticated destination status.
- [Domain handover v1](specs/domain-handover-v1.md) specifies coordinator
  authorization, stopped mail transfer, child reassignment and rollback.
- [Console succession stop v1](specs/console-succession-stop-v1.md):
  delegated, fenced predecessor stop and receipt for regular start succession.
- [Serve session modes v1](specs/serve-session-modes-v1.md): terminal and
  structured modes, the host default, admission, reason codes and the
  per-session projection.
- [Console attested session creation v1](specs/console-attested-create-v1.md):
  relay admission, server-set role provenance, and broker verification.
- [Session notices v1](specs/session-notices-v1.md): display-only envelope,
  fixture corpus, guarded notice delivery and writer rollout gate.
- [History row classes v1 design](specs/history-row-classes-v1.md): proposed
  runtime-command, compaction and notice classes, shared recognition rules and
  consumer schema fixture; runtime implementation follows separately.
- [Session runtime v1](specs/session-runtime-v1.md): hybrid direction
  (structured sources by default, real terminal takeover kept), the
  single-writer rule and per-provider signal map; the broader runtime is a
  design, while the Claude permission answer subsection describes an
  implemented path.
- [Codex approval answers design](specs/codex-approval-answers-design.md):
  proposed single-answerer model, metadata-only proxy contract change,
  authorization, audit record and failure modes for answering Codex approval
  requests via app-server; documentation only, pending the maintainer decision
  on #3584.
- [Antigravity CLI provider design](specs/agy-provider-design.md): proposed
  ACP runtime, launch admission, history and resume mapping, and staged
  implementation checks.
- [Antigravity CLI capability inventory](specs/agy-capability-inventory.md):
  sanitized observation record for agy 1.5.22: ten observed rows with
  supported, not supported, and unknown verdicts, plus a gate summary
  against the design's five capability gates.
- [Mailbox read events v1](specs/mailbox-read-events-v1.md): display-only
  conversation events for mailbox reads and acknowledgements, identity,
  transcript-offset ordering and authorization.
- [Send/composer and mailbox-wake design](specs/send-composer-mailbox-design.md):
  proposed shared evidence boundaries, merged-fix/issue matrix and contract tests;
  step 1 only, with no production behavior change.
- [Send v1](specs/send-v1.md): submission-time continuation guards, observation
  limits, durable idempotency claims, and refusal codes.
- [Session metrics v1](specs/session-metrics-v1.md): authenticated bounded
  retained-transcript growth, completion counts, separate ages and explicit unknowns.
- [Session context usage v1](specs/session-context-usage-v1.md): optional raw
  context-window facts, provider binding, bounded reads, and freshness.
- [Session display metadata v1](specs/session-display-metadata-v1.md): explicit
  roles, persisted auto/pinned titles, and exact-session revision-fenced updates.
- [Serve API v1](specs/serve-api-v1.md): HTTP and WebSocket endpoints,
  response/authentication rules, launch profiles, and session survival. Its
  endpoint map routes history, observation, automation, prompts, accounts,
  creation, terminal transport, and usage to topic contracts.
- [Native busy replies](specs/native-busy-replies.md): immediate client handoff,
  provider acknowledgment limits, and the separate explicit idle-only option.
- [Owner prompt intent design](specs/owner-prompt-intent.md): proposed explicit
  text/command choice, typed refusals, and coordinated caller migration;
  implementation requires review and consumer-owner agreement.
- [Session retitle v2](specs/session-retitle-v2.md): bounded title context,
  automatic scheduling, mutation fences, provider configuration, and privacy.
- [Session retitle v3](specs/session-retitle-v3.md): bounded semantic memory,
  incremental history projection, asynchronous operations, freshness, and
  long-session privacy/fencing guarantees.
- [Session coordination v1](specs/session-coordination-v1.md): normative
  core state machines, trust, authorization, and owned children. Its contract
  map routes schemas, mailbox, runtime recovery, interfaces, and federation
  to topic contracts.
- [Scoped worker delegation v1](specs/scoped-worker-delegation-v1.md): expiring
  operation and recipient scopes for supervised workers, revocation and audits.
- [Session board v1](specs/session-board-v1.md): opt-in cross-host board
  record, closed-session ledger and cursor, relay route, aggregator query
  contract, and the `agent-session board` CLI.
- [Session public metadata v1](specs/session-public-metadata-v1.md): bounded
  revision-fenced attachment requests, replay receipts, and read-back privacy.
- [Session lineage and work v2](specs/session-lineage-work-v2.md): the
  `lineage` (opener, parent, starter) and `work` (program and issue
  references) members of every session record, how each start path fills
  them, and the additive `origin` (launch parent) and `workspace` (grouping
  label) members.
- [Turn-state contract](turn-state-contract.md): runtime-bound activity state,
  privacy projection, replay, and provider setup behavior.
- [Activity stream v1](specs/activity-stream-v1.md): SSE stream, replay,
  reset, flow control, and privacy contract.
- [Control-plane observation v1](specs/control-plane-observation-v1.md): the
  centralized hook/session event plane, its bounded spool and privacy budget,
  the `agent-session diagnose` bundle, and broker release publication.
- [Session maintenance v1](specs/session-maintenance-v1.md): repair and
  maintenance operation contract.
- [Session maintenance v2](specs/session-maintenance-v2.md): successor contract
  adding record-only removal for a runtime with no safe signal boundary.
- [Mail audit v1](specs/mail-audit-v1.md): owner-only, paginated mailbox
  metadata, anomalies, source journal and notification evidence.

## Evidence and migration reports

- [Provider turn-signal evidence](provider-turn-signal-evidence.md): provider
  versions and lifecycle-signal evidence behind the turn-state integration.
- [Completion migration contract](reports/agent-session-completion-migration-contract.md):
  clap-first completion coverage and verification record.
