# Serve observation v1

Part of [Serve API v1](serve-api-v1.md). Its scope and shared rules also apply here.

## Health and session projections

Running session snapshots may include identifier-only `provider_continuity`
for daemon-owned clear, restart, and resume operations and for an in-TUI Claude or Codex switch of the conversation. Its schema, bounded
chain, persistence, and relay ownership rules are defined by
[Owned provider lifecycle continuity](coordination-federation-v1.md#owned-provider-lifecycle-continuity).

A session whose provider shows another conversation than the bound one carries
`conversation_switch`. The field is absent while the two agree. While a switch
is being followed, it can show `conversation-rebind-required` for a moment. It
holds:

- `reason`:
  - `conversation-live-elsewhere`: another managed session that is not stopped
    is bound to that conversation.
  - `conversation-owner-unknown`: the other session records could not be read.
  - `conversation-identity-hidden`: the hook sent only a digest of the
    conversation identity. An older `agent-hook` does so, and a Codex prompt hook
    does so before its private receipt or in a side chat. A focused Claude
    `/fork` composer also has no separate provider ID to bind.
  - `conversation-rebind-required`: the switch was seen but not bound;
    `agent-session rebind` can follow it.
- `observed_provider_session_id`: the conversation the provider shows, when its
  identity is known.
- `owner_session_id`: the other session, only with `conversation-live-elsewhere`.

Managed interactive Claude launches disable agent view in the pane environment.
The separate `claude agents --json` observer retains access to structured state.
A focused `/fork` composer blocks guarded sends and mailbox notices. Select
the main conversation to clear this warning. The fork label stays private.

A Claude pane running before the upgrade can still enter agent view without
producing a switch observation. Guarded sends and mailbox wakes stay enabled
unless a switch is observed. Restart the session to apply the launch setting.
The upgrade does not restart any session automatically.

While the field is present, `restart` (also with `--force`) and an account
switch refuse with `conversation-switch-unfollowed` before anything is typed,
stopped, or written, because the relaunch would open the bound conversation.
The error details repeat the field. An already queued Claude switch stays queued
with the blocking reason `conversation_switch_unfollowed`. The error message
names the ways out: resume the previous conversation in the provider, or make
the current one followable and use `rebind`. For a stopped session it names
`agent-session resume`. The automatic Claude
[failover](auth-failover-v1.md) and
[same-account recovery](claude-auth-recovery-v1.md) refuse in the same way.

A `resume` of a stopped session is not refused. It opens the bound conversation.
If the stopped provider had shown another one, the session view then carries
`conversation_not_opened`. It has the fields of `conversation_switch`, and:

- `open_command`: opens that conversation. It is `agent-session attach` with the
  other session when `owner_session_id` is present. Otherwise it is
  `/resume <id>`, which the user types in this session; the session then follows
  it. The field is absent with `conversation-identity-hidden`.

`rebind` cannot follow this conversation, because the new runtime does not show
it. The owner is read for each view, so the command can change. The field stays
until the session follows a switch to any conversation or starts a new runtime.

Every path that resumes a session keeps it: `agent-session resume`,
`POST /sessions/{id}/resume`, [boot recovery](../runbooks/serve-daemon.md#recovery-after-a-host-reboot)
and the [maintenance](session-maintenance-v1.md) resume actions. The results of
these paths carry the same object. The text output of `resume` and `list` has a
warning. A resume of a session that already runs opens nothing, so its result
omits the field.

`GET /healthz` additively reports the distinguishable health states a console
needs. `data.status` keeps its historical meaning — this handler answered — so an
existing consumer is unaffected. Beyond that:

- `data.health` is `healthy`, `degraded`, or `critical`.
- `data.runtime.state` is `available`, `degraded`, or `unavailable`, with
  `data.runtime.reasons` carrying stable codes.
- `data.runtime.executable_state` is `live`, `replaced`, or `unknown` from
  `/proc/<pid>/exe`. A daemon answering from a replaced executable is
  `unavailable`: an upgrade can leave the installation symlink correct while the
  live process holds a deleted inode.
- `data.runtime.coordination` is `available`, `absent`, or the stable read
  failure, where a registry from another release generation reports
  `runtime-version-skew` rather than `coordination-invalid`.
- `data.sessions.protected` counts sessions whose broker is ready with a fresh
  heartbeat. Their runtimes must not be restarted out from under an active claim
  or an uncertain operation.

`machine offline`, `runtime unavailable`, and `session protected` are three
different operator situations with three different responses. Machine
reachability is answered by receiving a response at all; the other two are the
fields above. Collapsing them into one generic offline state is the reporting gap
recorded in `sympoies/nils-cli#1409`.

- `GET /healthz`, `GET /sessions`, `GET /sessions/{id}/glance?tail=N` — reads, open on loopback. `GET
  /sessions` additively reports `data.observed_at`, sampled from daemon time after the returned session
  state is assembled, plus `data.agent_profiles` containing only ready server-owned `{ id, label, agent,
  provider_resume_import_supported, history_resume_supported }` launch-profile summaries.
  `data.capabilities.profile_resume_import` advertises support for selecting one of those safe ids during
  provider import; executable paths, configuration roots, readiness commands, and environment remain
  private. The route stays open, but the `resume_move` lineage field appears only for
  bearer-authenticated requests (see [Console resume-move v1](console-resume-move-v1.md#destination-admission-and-lineage)).

  `data.capabilities.resume_move_start_v1` is true when relay ingress and the
  native destination move configuration are available. See
  [Console resume-move discovery](console-resume-move-transport-v1.md#capability-discovery).

  `data.capabilities.managed_resume_command` remains false until an unqualified CLI resume can revalidate
  the daemon's active profile registry and readiness contract; consumers must copy the provider session
  ID during that skew. `data.capabilities.managed_account_handoff` advertises that this daemon
  understands the managed-handoff protocol; it does not make every session eligible. A session-level
  `capabilities` array contains `agent-session.codex-managed-account-handoff.v1` only for a live Codex
  app-server runtime whose launch-bound capability probe succeeded. Raw Codex tmux sessions and all
  Claude sessions omit that session capability.

  `GET /sessions` adds `codex_shell_v1` to that array while the daemon has a ready control connection
  to a running Codex app-server that supports user shell commands. It disappears when the connection
  closes and is checked again on the next one. See
  [Managed Codex shell execution](serve-prompt-v1.md#managed-codex-shell-execution).

  Consumers must require both the global protocol advertisement and the per-session capability before
  presenting managed handoff controls. `data.capabilities.codex_account_switch` and
  `data.capabilities.claude_account_switch` are each `true` only while that provider's broker
  (`AGENT_SESSION_CODEX_ACCOUNT_BROKER` / `AGENT_SESSION_CLAUDE_ACCOUNT_BROKER`) is configured; see
  [Account brokers](serve-accounts-v1.md#account-brokers). `codex_account_switch` is additive: older
  daemons omit it, and a Codex session's own `codex_account.supported` remains the per-session authority.

  `data.capabilities.agy_create` is `true` only while a fresh `POST /sessions` with `agent: "agy"` can
  launch: the agy binary (`AGENT_SESSION_AGY_BIN`, else `agy` on `PATH`) resolves, runs, and lists the
  `--sandbox` flag of `agy acp`, the same checks the managed launch applies. Otherwise it is `false`; clients treat an absent field as
  `false`. `data.capabilities.agy_version` is the version
  the resolved executable reported (`null` when none ran); it is informational and never refuses a
  launch. While creation is refused, `data.capabilities.agy_create_refusal` is `{"code": "<reason>"}`
  and `null` otherwise. Older daemons omit both. The probe result is cached for 30 seconds per resolved binary.
  `data.capabilities.agy_create_account` is `true` only while `agy_create` is `true` and
  `AGENT_SESSION_AGY_ACCOUNT_ROOT` is set to an absolute path in the daemon's environment; otherwise it is
  `false`, and clients treat an absent field as `false`. It does not promise that a given nickname has a
  usable login: a nickname without one is refused at create time with the existing `agy-account-*` codes.
  The check reads only the environment, never login files or nickname lists.

  `data.capabilities.session_modes`, the `session_modes` of a Claude launch
  profile summary, and each row's `session_mode`, `terminal`, `terminal_input`
  and `session_controls` follow [session modes](serve-session-modes-v1.md).

  Sessions report `running`, `stopped`, or `unknown` status plus a boolean `resumable` field and
  best-effort `repo_name` derived from the recorded `cwd`. New interactive records also expose optional
  `runtime_started_at`, `turn_state`, `last_prompt`, `last_message`, `last_prompt_state`, `last_prompt_continuity`, and
  `startup`; a profiled session also exposes its safe `agent_profile` id. When a known profile drift
  would make a stopped session fail resume, the daemon sets `resumable: false` plus one bounded
  `resume_blocked_reason` code. Old records and daemons omit the additive fields.

  Status comes from one tmux inventory (`list-panes -a`) that concurrent list requests share and the
  daemon reuses for up to 250 ms. Any daemon write to a tmux session (guarded input, attach input,
  interrupt, create, resume, delete, Claude account switch and authentication recovery) ends that reuse,
  so a read after a write observes the write. When the inventory cannot be read (tmux failed, exceeded
  one second, or returned more than 1 MiB), affected sessions report `unknown` rather than `stopped`,
  and the next request retries instead of reusing the failure. A positive `running` or `stopped`
  therefore reflects an inventory at most 250 ms old, and input admission never depends on it: guarded
  routes decide from an exact live pane identity probe.

  A create, resume or restart writes the session record before its tmux session exists. Until the
  launch records its pane, the session reports `unknown`, not `stopped`, and `startup.state` is
  `starting` (a one-shot `run` session has no `startup`). No exit is written to the lifecycle journal in
  this interval. The launch owns the session record lock, which the kernel releases when its process
  dies. A `starting` record without that owner and without a tmux session reports `stopped`, and its
  startup becomes `failed`, also after a daemon restart. `agent-session list`, `glance` and
  `GET /sessions` apply the same rule.

  `GET /sessions/{id}/glance` shares one pane capture among requests for the same session that arrive
  within a 15 ms intake window; a request arriving after the capture starts uses a new capture. A
  capture is bounded to one second and 4 MiB, and the daemon runs at most four captures at once across
  sessions. A capture that fails or exceeds a bound returns `tmux-capture-failed`.

  A running session with a supported guarded route and a verifiable controller,
  provider conversation, and applied account advertises
  `agent-session.reply-delivery.idle-boundary.v1` in its `capabilities` array.
  Native Codex uses the launch-bound proxy and applied Codex account binding.
  Claude uses a launch-bound pane, provider conversation and applied Claude
  account binding. A capable session may omit `idle_ready_boundary` while
  busy, blocked, consumed or unobservable.

  When available, `idle_ready_boundary` contains `generation` (a decimal
  string that increases within the incarnation) and `token` (an opaque
  string). Use that token with the observed `session_incarnation` in the
  [guarded prompt request](serve-prompt-v1.md#idle-ready-boundary). The stored
  boundary follows positive provider idle and empty-composer admission.
  Consumption, an intervening turn, changed conversation or applied account,
  and lost runtime control invalidate the old token. A verified conversation
  replacement begins a new provider watermark comparison within the same
  incarnation. Account and control changes within a conversation retain its
  spent watermark. The watermark and provider identifiers stay private.

  The list reads the stored boundary. An on-demand background batch probes
  up to four eligible sessions, with a shared one-second observation budget
  and at most one batch in flight per daemon. All list requests share these
  batches and one pace for each session:

  - A session is probed again after 2 seconds when the list shows it as idle
    without `idle_ready_boundary`, and after 5 seconds in every other case.
  - A changed turn state or incarnation makes a session due at the next list
    request.
  - A probe that could not run does not count. The next list request tries it
    again.
  - The sessions that have waited longest come first.

  A draft that a user types or deletes can therefore show in the list up to 5
  seconds late, or later when more than four sessions are due. List rendering
  does not await these provider reads. Slow or unobservable sessions may omit
  readiness until a later list. Repeating positive observations with the same
  evidence reuses the available token. The dispatch path rechecks the live
  admission and watermark, so a cached list does not grant an input by itself.

  `data.capabilities.last_prompt` advertises the list `last_prompt` preview: the most recent user prompt
  for a running Codex/Claude session, resolved from the exact provider transcript so it reflects prompts
  submitted through any input path (web console, SSH/Termius, or raw `tmux attach`). Codex Goal creation
  and objective edits also update this preview as `Goal: <objective>` in transcript order; later user
  messages replace it. Goal status/usage updates and internal continuation context do not revive an older
  instruction. Goal observation is preview-only and never emits `prompt_submitted` or acknowledges a
  broker input delivery.

  Accepted Claude `queue-operation` enqueue records and human `queued_command` attachments update
  both cold and incremental previews immediately, including input accepted during a running turn.
  Stale `last-prompt` markers cannot replace a newer human prompt.
  For a Claude session started with a launch notice, `last-prompt` and queued-input echoes of the
  receipt-bound notice never become `last_prompt`. An echo counts as the notice when it equals it
  (including inside the paste envelope), equals it after whitespace flattening with no ellipsis (a notice
  under the provider's echo limit), or is a flattened prefix that ends in `…` and covers the whole header
  line. Matching is keyed to the launch binding: without it, or for text that differs from the bound
  notice, the same text stays visible. A later queued notice is not covered.

  `data.capabilities.last_message: true` advertises an optional `last_message` object:
  `{ role: "user" | "assistant" | "notice", text, submitted_at?, truncated, row_class?, compaction?, shell_command? }`.
  It contains the newest eligible message in transcript order, from the same incremental tracker and cold window.
  Runtime commands, Claude shell-escape rows and completed compactions use
  [History row classes v1](history-row-classes-v1.md), including its exact text, 65,536-scalar bound,
  compaction metadata and `shell_command` object (an output row has empty `text` and stays eligible).
  These classes do not update the human `last_prompt` preview or emit human submission events.

  Thinking, tool payloads, internal context, and foreign/sidechain Claude messages are excluded.
  Ordinary previews use the 16 KiB UTF-8 text cap, remove unsupported control characters (retaining
  newline and tab), and apply the same image-wrapper hygiene. Timestamps are included only when
  valid. Goal metadata updates `last_prompt` only. There is no separate `last_message_state`;
  it is omitted during pending/unavailable projections or without eligible text. Consumers can
  fall back to `last_prompt` when it is absent. Neither preview appears on the shared session board.

  Inline string-valued `image_url` content is elided before parsing, preserving surrounding user text
  without retaining image payloads. Ordinary prompt/message admission retains the 256 KiB record bound;
  classified display records use the existing 16 MiB provider window. For Codex records containing an
  actual image, paired image name/path wrapper lines are removed from the list preview so they cannot
  hide the user question; submission-event text stays unchanged. If cold recovery starts mid-history, the
  first existing Goal snapshot establishes its comparison baseline without replacing a newer prompt,
  unless its event timestamp identifies a new Goal creation. An objective edit cannot be inferred from an
  isolated existing snapshot; subsequent objective changes are observed normally.

  The 64 KiB per-read and 16-read catch-up budgets remain in force; oversized non-image records still
  fail closed. On first discovery the daemon opens an append tail and queues one at-most-64-MiB cold
  recovery outside the list-response path. Cold recovery and remaining append catch-up are single-flight per
  session and share a daemon-wide concurrency bound. Eligible running Codex/Claude sessions add
  `last_prompt_state` with one of `current`, `pending`, or `unavailable`. `current` may include
  `last_prompt`; `current` without it authoritatively means the caught-up transcript has no eligible user
  prompt.

  `pending` means exact-source discovery, cold recovery, or known append catch-up is in progress and
  omits the preview rather than reporting a stale cached value. `unavailable` means the exact source
  cannot currently be used or its continuity was invalidated, and also omits the preview. After
  continuity invalidation, every caller continues to see `unavailable` until one response can expose an
  authoritative `current` projection. The response-only opaque `last_prompt_continuity` token is 16-128
  URL-safe ASCII characters, is present with eligible states, and rotates whenever exact transcript
  continuity is lost, including across daemon restarts.

  Consumers may retain a pending preview only when this token and the runtime identity both match.
  Sessions without enough runtime/provider identity to be eligible omit both fields. Later list polls validate
  metadata/continuity and consume warm appends within the existing 16-read budget. They retain the
  newest caught-up preview in process memory and avoid
  recurring cold scans when the stable registry is at capacity. Rotation, truncation, or identity drift
  invalidates that memory and forces exact rediscovery. The text is returned in the response only and is
  never logged or persisted by the daemon; the daemon never guesses a transcript match.

  `startup` is the metadata-only `agent-session.startup.v1` projection shared by create, list, and glance
  responses. Its state is `starting`, `ready`, or `failed`; its bounded stage is `record`, `tmux`,
  `runtime`, `app_server`, `proxy`, `provider_client`, or `initial_connection`. A Codex session whose
  automatic runtime selection kept the raw TUI adds `runtime_fallback` with one allowlisted reason:
  `codex-unavailable`, `codex-version-unrecognized`, `codex-version-too-old`,
  `codex-app-server-transport-unavailable`, `codex-app-server-runtime-dir-unavailable`,
  `codex-app-server-runtime-dir-unsafe`, `codex-app-server-socket-path-too-long`, or
  `codex-app-server-runtime-unavailable`.

  It is absent for an app-server runtime and for an explicit `AGENT_SESSION_CODEX_RUNTIME=raw`. Failed
  projections add an RFC 3339 `occurred_at` captured from the private failure marker, boolean
  `retry_safe`, one reviewed message, and one allowlisted code: `runtime-helper-unavailable`,
  `agent-binary-unavailable`, `working-directory-unavailable`, `terminal-runtime-create-failed`,
  `app-server-start-failed`, `proxy-start-failed`, `provider-client-exited`,
  `provider-configuration-rejected`, `startup-trust-required`,
  `startup-prompt-required`, `startup-timeout`, `startup-exited`, or
  `claude-account-switch-resume-failed`, or `claude-account-switch-cleanup-incomplete`.

  A failure whose cleanup could not finish adds a bounded `cleanup` object with `state` of `pending` or
  `blocked` and one allowlisted `reason`: `session_still_running`, `process_boundary_live`,
  `runtime_identity_changed`, `runtime_identity_unavailable`, `termination_failed`,
  `termination_timeout`, `verification_failed`, `cleanup_unavailable`, or `unknown`. `cleanup` is absent
  when cleanup completed or was never attempted, so a projection that omits it carries no caveat. Cleanup
  is strictly secondary: it never replaces the primary startup failure, because the original create/start
  error is what explains the failure and a termination error would hide it.

  When cleanup does not complete, the session record is deliberately retained rather than removed — a
  live boundary with no record would be unreachable from the Console — and the runtime is not marked
  never-launched. Managed launchers retain only bounded stage/failure markers in the record and keep
  bounded stderr in private local files. For a non-zero provider exit without an app-server
  diagnostic, `agent-session logs <id>` includes the exit status and up to 4096 bytes of redacted
  stderr when available. The session projection never includes this output.

  Fresh create/start observes startup for up to five seconds (the existing capture-timeout override
  also bounds this observation). An observed stop before provider readiness returns HTTP 500 with
  `error.code: "start-failed"`, rather than a successful stopped session. Its `error.details` contains
  the retained `session_id`, failed `startup` projection, `reason: "runtime-exited-during-startup"`,
  nullable numeric `provider_exit_code`, optional redacted `stderr_tail` capped at 4096 bytes, boolean
  `retryable` and `safe_to_retry`, `next_action`, `recovery.action`, and `cleanup`.

  Retry is allowed only after verifying that the recorded runtime boundary has stopped. Missing exit or
  diagnostic evidence remains null/absent; it is never invented. Startup timeout or an unobservable
  runtime does not prove failure or authorize retry.

  A recognized folder-trust screen returns the same `start-failed` envelope with
  `reason: "startup-trust-required"` and `next_action: "configure_provider_trust"`; recognized
  sign-in/setup screens use `reason: "startup-prompt-required"` and `next_action: "configure_provider"`.
  These prompts are never answered automatically. Failed-launch cleanup is attempted and reported;
  incomplete cleanup uses `next_action: "inspect_session"` and always disables retry. The failure
  response includes a bounded, redacted diagnostic only; the durable session projection remains
  metadata-only.

  Raw argv, environment, provider responses, stderr, prompts, and filesystem paths are never copied into
  the projection.

  A record that reached `ready` keeps that state after an ordinary later stop, so consumers must not
  relabel normal session termination as startup failure. A fresh managed Codex client that exits nonzero
  before binding its first provider thread reports `provider-client-exited`, even if an earlier view
  reported `ready` from the initial proxy connection. A resume starts a fresh startup lifecycle for its
  new runtime generation; synchronous launch rollback restores the prior projection and private
  diagnostic artifacts. A leftover resume backup from an interrupted process blocks another resume before
  mutation so the only copy of prior diagnostic state is not silently discarded.
- `GET /usage` — read-only provider usage report, open on loopback. The serve envelope contains
  `data.usage.schema_version: "agent-session.usage.v1"` and provider entries for Codex and Claude.
  Provider readers are bounded by `AGENT_SESSION_USAGE_TIMEOUT_MS` (default 45000). The Claude reader
  forwards that budget to its nested probe with five seconds reserved before the outer hard deadline when
  the budget is at least six seconds; shorter budgets use a one-second inner minimum. A positive
  `CLAUDE_PROMPT_SEGMENT_CLAUDE_TIMEOUT_SECONDS` override is kept when it fits and clamped when it
  exceeds that inner budget. Timed-out helpers are killed as a process group before their output pipes
  are read.

  Provider readers preserve partial success, preserve reset timestamps as `reset_at_epoch` epoch seconds
  plus textual `reset_at` when supplied by the helper, and redact tokens, local auth paths, and private
  account identifiers from scoped error messages. Failed providers may include the additive
  provider-neutral `reason_code` contract (`auth_required`, `auth_expired`, `billing_past_due`,
  `subscription_inactive`, `organization_disabled`, `permission_denied`, `rate_limited`,
  `service_unavailable`, `timeout`, or `unknown`) copied only from the helpers' allowlisted structured
  field.

  The authenticated, cached, per-account successor is `GET /usage/v1`, specified under [Provider usage
  and resets](serve-usage-v1.md#provider-usage-and-resets).
- `GET /repos/remote-url?cwd=...` — authenticated repository lookup. `cwd` is
  required. The ordinary serve envelope returns `data.url` as a normalized
  credential-free HTTPS URL for any parseable Git origin host, or `null` when
  the directory has no supported remote.
- `GET /sessions/{id}/buffer` — open on loopback. Returns the tmux server's
  latest global clipboard buffer after using `id` only to verify that the
  requested session exists. The buffer is not scoped to that session.
- `GET /workdirs?q=...&limit=N` — authenticated read; searches only the default operator roots (`$HOME/Project` and
  `$HOME/.config`) with bounded depth, count, and elapsed-time limits. Add `git_only=true&exclude_worktrees=true` for
  the curated project picker: only primary git working trees are returned, ordered by most-recent session cwd usage
  (`last_used`) and then name/path.

## Activity stream

- `GET /activity/events` — authenticated metadata-only SSE for activity snapshots and heartbeats. Events
  carry a daemon-boot `stream_id` and increasing `sequence`; `Last-Event-ID` enables
  count-and-byte-bounded replay, while stale/foreign cursors and lagged consumers receive a reset.
  Concurrent subscribers are daemon-capped and saturation returns a stable polling-fallback error.
  Provider hooks only update durable local activity files; a daemon filesystem watcher publishes changes
  through bounded nonblocking queues.

  Payloads and SSE frames are serialized once and shared; an oversized snapshot emits a transition-only
  content-free `oversized_snapshot` reset that requires immediate polling rather than entering replay or
  broadcast retention. Notification storms converge through a trailing quiet debounce and refresh starts
  spaced by an explicit minimum cadence. Backend rescan flags force a full refresh; sessions-root loss
  re-arms a replacement recursive watcher or degrades the stream. A runtime refresh failure sends
  existing subscribers one terminal reset followed by EOF, pauses heartbeats and returns 503
  `activity-stream-unavailable` to new subscribers. The broker retries one collection at a time after
  250 ms, doubling the delay up to 15 seconds while the watcher remains healthy. It logs one timestamped
  warning with a safe error code per episode. A successful refresh installs the snapshot before
  heartbeats and new subscriptions resume, even if sessions are unchanged. Startup failures, watcher
  errors, failed root rearming and closed notification channels keep the stream unavailable until restart.

  The stream and `/sessions` share one snapshot source. Terminal resets use unique sequences while
  retaining the last successful snapshot observation anchor, and typed projection omits absent nested
  leaves while preserving session-level `turn_state: null`. The existing `/sessions` read remains the
  old-peer and gap-reconciliation path. The exact wire/privacy contract is
  [activity-stream-v1](activity-stream-v1.md).
