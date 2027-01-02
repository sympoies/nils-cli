# Session Board V1

## Status and ownership

- Status: implementation contract for the `agent-session` session board.
- Schema family: `agent-session.board*.v1`.
- Owner: `nils-agent-session` (daemon projection, closed ledger, relay route,
  and CLI). The deployment's aggregator owns cross-machine aggregation,
  retention, and the query route in [Aggregator query contract](#aggregator-query-contract).
- Program key: `agent-console-board-2026-09`, item A0. Implementation items A1
  (local projection), A2 (closed ledger), and A5 (CLI) follow this contract.
  A5 shipped in two steps: A5a is the CLI with local mode, and A5b adds the
  daemon relay route and relay mode.
- Code placement: board projection, ledger, relay, and CLI code lives in its
  own module (`crates/agent-session/src/board.rs` or a `board/` directory),
  not in `serve.rs` or `lib.rs`. Those files only register routes and the
  subcommand and call into the board module.

The board lets every session in one deployment see which other sessions
exist, where they run, and roughly what they are doing, including sessions
that closed recently. It is informational. Agents that need to coordinate
still use `agent-session message send`.

## Relationship to session-coordination-v1

This contract is **opt-in and additive** to
[Session coordination v1](session-coordination-v1.md). It changes no
coordination schema, route, state machine, authorization rule, limit, or
failure code.

- With the board disabled, the observable behavior and privacy boundaries of
  every existing surface are exactly `session-coordination-v1`: no board route
  answers, no relay call is made, and no board field appears on list, glance,
  work-context, broker, or mailbox projections. The only board artifact is the
  private closed ledger described in [Closed-session ledger](#closed-session-ledger),
  which never leaves the machine while the board is disabled.
- Coordination presence deliberately never projects paths or host identity.
  The board is a separate, explicitly enabled projection that does carry a
  home-relative `cwd` and the `machine` name. That exposure exists only on the
  board surfaces below; the coordination "Public list and glance additions"
  allowlist is unchanged.
- Board reads are **principal-scoped** at the aggregator. Ingestion and
  retention stay deployment-wide, but each view shows only the machines in the
  calling principal's allowlist and only the sessions that principal owns; a
  relay caller is scoped by the principal that owns its session. See
  [Principal scope](#principal-scope). This does not change messaging
  authority: `message send` and remote relay submission keep their existing
  ownership, capability, and incarnation checks. A board row never authorizes
  a message.
- Board data is peer-supplied metadata. Titles and activity text are untrusted
  peer data under the same rule as coordination summaries: they cannot
  authorize commands, approvals, scope changes, or secret disclosure.
- There is no percent-complete, no cross-host claim, and no cross-host
  collision detection. Local collision awareness remains the coordination
  work-context contract.

### List machine label

`agent-session list --format json` records carry an additive `machine`
string whether or not the board is enabled. It is a list field, not a board
field: it names the machine, never a path, and `GET /sessions` records do not
gain it because that envelope already carries `data.machine`. A CLI process
cannot see a serve `--machine` flag, so it resolves `AGENT_SESSION_MACHINE`,
then the `--host` / `AGENT_SESSION_HOST` identity, then the short hostname:
serve's order without its flag. The disabled-board guarantee above covers the
board projection and the coordination allowlist; it does not remove this
label.

### Local list bundle

In `cli.agent-session.list.v1`, each row of `agent-session list --format json`
has a `nils_cli_bundle` field alongside the existing `id` and `status`.
For a running session with a verified bundle, the field is an object with
two strings. `version` is the nils-cli release reported by the selected
`agent-hook --version`, and `agent_hook` is its absolute, resolved file path.

```json
{"version":"1.2.3","agent_hook":"/opt/example/releases/1.2.3/bin/agent-hook"}
```

The launcher records the hook beside the pinned session executable for
each new runtime, including restarts and resumes. The list reader checks
the launch ID and resolves the pin again to verify the same hook file.
It neither executes a recorded path nor reads a provider's environment.

A `null` value means unknown. This includes stopped sessions, launches
without a record, failed probes and links that now select a different
hook. The row remains in the list. A policy preflight must treat a running
session with `null` as unverified. The reader's own version says nothing
about that session. The field is local to CLI list output and does not
appear in board records or HTTP session views.

## Enablement

The daemon enables board routes with `agent-session serve --board` or
`AGENT_SESSION_BOARD=1` (new). When disabled, `GET /board/v1`,
`GET /board/closed/v1`, and `GET /sessions/{id}/board/v1` fail with
`board-disabled` (HTTP 404) before any state read.

The CLI local mode reads the local state directory directly and does not
depend on daemon enablement, because it exposes nothing that
`agent-session list` does not already show to the same local user.

## Record

Every board surface carries records with this shape. The record has no
`schema_version` of its own; its enclosing envelope names
`agent-session.board-record.v1` in `record_schema`.

```json
{
  "machine": "host-a",
  "session_id": "20260928-073057-claude",
  "session_incarnation": "runtime-launch-id",
  "messaging_supported": true,
  "repo_name": "nils-cli",
  "cwd": "~/Project/nils-cli",
  "provider": "claude",
  "agent_profile": null,
  "model": null,
  "reasoning_effort": null,
  "title": "Specify the session board",
  "title_state": {"activity": "Drafting the closed-ledger section"},
  "codex_account": {
    "state": "applied",
    "selected_account": "acct-a",
    "revision": 4,
    "applied_runtime_id": "runtime-launch-id",
    "next": {"account": "acct-b", "revision": 5, "state": "queued", "blocking_reason": "turn_active"}
  },
  "turn_state": {
    "phase": "working",
    "phase_changed_at": "2030-01-01T00:00:00Z",
    "current_turn": {
      "provider_turn_id": "turn-1",
      "last_progress_at": "2030-01-01T00:04:00Z",
      "in_flight_tool": {"started_at": "2030-01-01T00:02:00Z"},
      "attention": null
    },
    "last_turn": {"provider_turn_id": "t0", "completed_at": "2030-01-01T00:00:00Z", "outcome": "completed"},
    "source": {"confidence": "authoritative"}
  },
  "state": "live",
  "runtime_status": "running",
  "created_at": "2030-01-01T00:00:00Z",
  "updated_at": "2030-01-01T00:04:00Z",
  "last_terminal_activity_at": "2030-01-01T00:04:00Z",
  "closed_at": null,
  "close_reason": null,
  "summary": null,
  "role": null,
  "lineage": null,
  "work": null,
  "launch_env": {}
}
```

Timestamps are RFC 3339 UTC strings, as in `SessionView`. Every field is
always present; an unavailable value is `null`, never omitted. The optional
members are the aggregator annotations `console_owner`, `orphaned`, and
`subtree` described in [Aggregator annotations](#aggregator-annotations),
which are not board-record fields.

`role`, `lineage`, and `work` are additive `lineage.v2` and `work.v1`
extensions (see [Extensions](#extensions)). Each is `null` when the session
has none, or when the record comes from a daemon or ledger entry that predates
the extension. A session with lineage and work looks like this:

```json
{
  "role": "coordinator",
  "lineage": {
    "parent": {"machine": "host-a", "session_id": "parent", "session_created_at": "2030-01-01T00:00:00Z"},
    "opener": {"machine": "host-a", "session_id": "opener", "session_created_at": "2030-01-01T00:00:00Z"},
    "parent_revision": 1,
    "starter": {"kind": "session", "via": "console"},
    "budget": null
  },
  "work": {
    "program": {"provider": "github", "repository": "owner/program", "number": 44},
    "issues": [{"provider": "github", "repository": "owner/repo", "number": 2032}],
    "inherited": true
  }
}
```

### Field sources

"`SessionView`" means the per-session projection that `agent-session list` and
`GET /sessions` already build. "New" marks a value this contract introduces.

| Group | Field | Type | Source |
| --- | --- | --- | --- |
| Identity | `machine` | string | New per-record field, stamped by the process that serves the record, never stored: on daemon routes it is the existing serve machine identity (`--machine`, `AGENT_SESSION_MACHINE`, `--host`, short hostname), also reported in the serve envelope `data.machine`; in CLI local mode see [Mode selection](#mode-selection). It always equals the enclosing envelope `machine`. |
| Identity | `session_id` | string | `SessionView.id`. |
| Identity | `session_incarnation` | string or null | `SessionView.session_incarnation`; null when the record has no current runtime launch. |
| Identity | `messaging_supported` | bool | New derivation, same meaning as `messaging_supported` in `agent-session.remote-peers.v1`: this session can currently receive a remote message. See [Messaging support](#messaging-support). |
| Place | `repo_name` | string or null | `SessionView.repo_name`, which is the final path component of the session `cwd`. It is not an `owner/name` origin. |
| Place | `cwd` | string or null | New derivation from `SessionView.cwd`: normalized absolute home and cwd paths are canonicalized before replacing the home prefix with `~` (for example `~/Project/x`). Symlink-equivalent paths retain the same relative identity. A cwd outside canonical home, an unresolved home or cwd (including a deleted checkout), or a home resolving to `/` is `null`, never an absolute path. There is no lexical fallback when canonicalization fails. |
| Place | `provider` | string | `SessionView.agent` (for example `codex`, `claude`, `dsh`). |
| Place | `agent_profile` | string or null | `SessionView.agent_profile`. |
| Context usage | `context_usage` | optional object | Five allowlisted raw facts from the shared session view; omitted when unavailable. See [session-context-usage-v1](session-context-usage-v1.md). |
| Model | `model` | string or null | Bounded `SessionView.model`; `null` means unknown. |
| Model | `reasoning_effort` | string or null | `SessionView.reasoning_effort`; `null` means unknown. |
| Doing | `title` | string or null | `SessionView.title`. |
| Doing | `title_state.activity` | string or null | `SessionView.title_state.activity`. `title_state` is `null` when retitle is disabled or unavailable (`SessionView.title_state` absent); otherwise it contains only `activity`. |
| Progress | `codex_account` | object or null | `SessionView.codex_account`, projected like the `list` row member to `state`, `revision`, optional `selected_account` and `applied_runtime_id`, and optional `next` (`account`, `revision`, `state`, `blocking_reason`). Failure text is excluded. `null` when the view has none. |
| Progress | `turn_state` | object or null | `SessionView.turn_state` (the [turn-state contract](../turn-state-contract.md)), projected to the allowlisted fields below. `null` when the session has no turn state. |
| Progress | `turn_state.phase` | string | `TurnState.phase`: `starting`, `working`, `waiting`, `needs_input`, `unresponsive`, or `unknown`. |
| Progress | `pane_response` | optional object | Latest `agent-session.pane-response.v1` event: `event: pane_unresponsive`, `operation: submit` or `clear`, `session_id`, `session_incarnation`, `started_at`, `observed_at`, and positive `bound_seconds`. Metadata only; retained after status clears. See [composer response observation](stale-drafts-v1.md#unresponsive-pane-observation). |
| Progress | `unsubmitted_attempt` | optional true | The latest retained guarded or structured prompt may remain in the live composer, which is observably occupied or cannot be observed. JSON list rows expose the same signal. See [attempt read-back](send-v1.md#read-back-a-guarded-attempt). |
| Progress | `turn_state.phase_changed_at` | string | `TurnState.phase_changed_at`. |
| Progress | `turn_state.diagnostic` | optional object | Bounded reasons `completion_evidence_pending`, `completion_evidence_missing`, `resolved_after_quiet_threshold`, `codex_progress_quiet`, `codex_startup_idle_unverified`, `codex_runtime_stopped`, `claude_runtime_stopped`, or `agy_runtime_stopped`. Startup and stopped runtime diagnostics carry only their reason. Quiet reasons include `quiet_threshold_seconds: 300`, parseable `quiet_since`, and `quiet_signal` (`current_turn.last_progress_at`, `current_turn.started_at`, or `semantic_event.observed_at`). Completion reasons may include the allowlisted `completion_candidate_reason` enum. Unknown members are excluded. |
| Progress | `turn_state.current_turn` | object or null | `TurnState.current_turn`, projected to `provider_turn_id`, `last_progress_at`, optional `in_flight_tool` and `attention`. |
| Progress | `turn_state.current_turn.provider_turn_id` | string or null | `CurrentTurn.provider_turn_id`. |
| Progress | `turn_state.current_turn.last_progress_at` | string or null | `CurrentTurn.last_progress_at`. |
| Progress | `turn_state.current_turn.in_flight_tool` | optional object | Only `started_at`, the RFC 3339 receipt time of the oldest unfinished tool in the open turn. Omitted on stopped or closed rows and when evidence is insufficient. Absence does not establish idle. |
| Progress | `turn_state.current_turn.attention` | object or null | `CurrentTurn.attention`, projected to `kind`, `requested_at`, optional nonnegative integer `pending_count`, and optional `certainty` (`exact` or `conservative`). Older inputs omit the new fields. |
| Progress | `turn_state.last_turn` | object or null | `TurnState.last_turn`, projected to `provider_turn_id`, `completed_at`, `outcome` and optional `provider_failure_kind`. |
| Progress | `turn_state.last_turn.provider_failure_kind` | optional string | `agy_login_expired`, `authentication`, `billing`, `invalid_request`, `max_output_tokens`, `organization`, `provider_capacity`, `service`, `unknown` or `usage_exhausted`. Consumers must accept unfamiliar values without triggering recovery. See [turn state](../turn-state-contract.md#turn-state). |
| Progress | `auth_incident` | optional object | Typed provider authentication incident and notification receipts, bound to the current runtime directly or through a carried `auto_settle` schedule; see the [turn-state contract](../turn-state-contract.md#provider-authentication-incidents). Absent before an incident is observed. |
| Progress | `auth_recovery` | optional object | Claude generation recovery outcome: `account`, `generation`, `state` (`re_verified`, `deferred_until_idle`, `restarted`, or `still_failing`), `provider_verified`, and optional `reason`. |
| Progress | `auth_detection_health` | optional string | `structured`, `degraded_terminal_fallback`, `degraded_source_unavailable`, `degraded_store_unavailable`, or `degraded_queue_capacity`; absent before observation. Unrecognized values are omitted. |
| Progress | `auth_detection_detail` | optional object | Fixed `reason` and `remedy` strings derived from a recognized degraded health value. See [authentication JSON fields](../turn-state-contract.md#authentication-json-fields) for the mapping and restart instructions. Current-launch Claude hook evidence keeps health `structured` through pane sampling. A terminal incident remains inferred. |
| Progress | `turn_state.source.confidence` | string | `TurnState.source.confidence`: `authoritative`, `observed`, or `inferred`. |
| Lifecycle | `state` | string | New derivation: `live`, `stopped`, or `closed`. See [Lifecycle states](#lifecycle-states). |
| Lifecycle | `native_notice` | object or absent | Per-incarnation Claude native notice verdict from the same readiness check notice admission uses: `state` `not-attached` with the recorded launch `reason` (`host-rule-disabled`, `provider-version-unsupported`, or `provider-version-unreadable`), `mounted-not-ready` with `reason` `module-binding-mismatch` or `module-readiness-unavailable` (the incarnation mounted the module but its readiness fails), or `attached` (bound and ready; no `reason`). Absent when there is no verdict: a non-Claude session, a record without an incarnation, or one that never mounted a module. |
| Lifecycle | `runtime_status` | string or null | `SessionView.status` (`running`, `stopped`, `missing`, or `unknown`) at projection time; `null` on a closed record. New on the board so a consumer can tell a proven stop from an unverified probe. |
| Lifecycle | `created_at` | string | `SessionView.created_at`. |
| Lifecycle | `updated_at` | string | `SessionView.updated_at`; on a closed record, the last value before close. |
| Lifecycle | `boot_recovery` | object or absent | Last boot recovery receipt: `resumed`, `skipped` with a reason, or `failed` with a typed error code. The board omits `conversation_not_opened`, because it names a provider conversation. Present when `boot_recovery.v1` is advertised and a receipt exists. |
| Lifecycle | `runtime_exit` | object or absent | Current stopped runtime exit reason and explicit Resume action; see [Unexpected provider exit](../runbooks/session-lifecycle.md#unexpected-provider-exit). Present when `runtime_exit.v1` is advertised and evidence exists. |
| Lifecycle | `last_terminal_activity_at` | string or null | `SessionView.last_terminal_activity_at`; the latest observed terminal activity, or null when unavailable or absent from an older record. A `deleted` or `archived` closed record always carries it: the observed exit time when one exists, otherwise the close time. Present when `terminal_activity.v1` is advertised. |
| Lifecycle | `closed_at` | string or null | New. The ledger append time for `deleted` or `archived`; the aggregator's first confirmed absence for `vanished`. `null` unless `state` is `closed`. |
| Lifecycle | `close_reason` | string or null | New. `deleted`, `archived`, `exited`, or `vanished`. See [Close reasons](#close-reasons). `null` unless `state` is `closed`. |
| Role | `role` | string or null | `SessionView.role`: `coordinator`, or `null`. See [session-lineage-work-v2](session-lineage-work-v2.md#role). |
| Lineage | `lineage` | object or null | `SessionView.lineage`, projected to `{parent, opener, parent_revision, starter, budget}`; `null` for a session started before lineage existed. References are `{machine, session_id, session_created_at}` and never carry an incarnation. `parent` is the session responsible for this one now, `null` for a root; `opener` is the session that started it, `null` for a console, operator or HTTP start; `parent_revision` counts parent changes. Root and depth are not projected: a reader derives them by following `parent` between records by `(session_id, session_created_at)`. Service-board views may redact any out-of-grant `parent` or `opener` to `null`; `starter` is `{kind, via}`; `budget` is the stored subtree budget, or `null`. See [session-lineage-work-v2](session-lineage-work-v2.md#lineage). |
| Work | `work` | object or null | `SessionView.work`, projected to `{program, issues, inherited}` (provider references `{provider, repository, number}`); `null` for a session with no program or issue. The revision is not exposed. See [session-lineage-work-v2](session-lineage-work-v2.md#work). |
| Reserved | `summary` | string or null | Reserved for the `agent-session.work-context.v1` `summary` (at most 240 UTF-8 bytes). v1 producers always emit `null`; v1 consumers accept a string or `null` and must not depend on it. |

No `extensions` token advertises `codex_account` or the added `turn_state`
identifiers (`current_turn.provider_turn_id`, `last_turn.provider_turn_id`,
`last_turn.completed_at`). A producer predating them omits those members
entirely; read that as unknown. A closed-ledger entry stored by an older
producer is served by a current one with those members set to `null`.

Any `SessionView` field not in this table is excluded, in particular
`last_prompt`, transcripts, pane content, `attach_command`,
`ssh_attach_command`, `tmux_session`, `prompt_file`, `log_file`, provider
resume identity, Codex failure text and credentials, work-context scopes and claims, mailbox
counts and capabilities. The bounded `role`,
`lineage`, and `work` objects above replace none of these: they name
sessions and public provider references only. Unknown upstream
`turn_state` fields are dropped, not passed through.

Quiet diagnostics are omitted unless all four fields meet these bounds.
Pending completion diagnostics retain only the reason and optional candidate
classification. Other reasons and unknown nested fields are dropped. This explains
inferred uncertainty; it never proves completion, clears attention, or
authorizes input. Native wake still requires separate bound idle proof.

### Lifecycle states

- `live`: the record exists and its runtime is running (`SessionView.status`
  is `running`), or its launch is still in progress. A launch in progress has
  `runtime_status: unknown` and `messaging_supported: false`; see
  [Observation](serve-observation-v1.md).
- `stopped`: the record still exists, no launch is in progress and no runtime
  is proven running (`SessionView.status` is `stopped`, `missing`, or
  `unknown`). The session may
  be resumable. `runtime_status` distinguishes a proven stop from a failed or
  timed-out probe.
- `closed`: the record was removed and now exists only as a closed-ledger
  entry or an aggregator-retained row.

A resume keeps `session_id` and `created_at` and rotates
`session_incarnation`, so the same board row moves from `stopped` back to
`live`. The row identity is `(machine, session_id, created_at)`; a later
record that reuses a `session_id` has a different `created_at` and is a
different row.

### Close reasons

| Reason | Writer | Meaning |
| --- | --- | --- |
| `deleted` | daemon ledger | The record was removed by delete (CLI, `DELETE /sessions/{id}`, group cleanup, or the maintenance `remove_console_record` action). |
| `archived` | daemon ledger | The record was removed by archive (`POST /sessions/{id}/archive` or group archive), which also wrote history-archive metadata. |
| `exited` | none in v1 | Reserved. v1 producers never write it; consumers accept it. See [Decision: runtime exit is not a close](#decision-runtime-exit-is-not-a-close). |
| `vanished` | aggregator only | The record disappeared from a reachable machine's snapshot with no ledger entry. See [Vanished records](#vanished-records). A daemon never writes it. |

### Decision: runtime exit is not a close

Settled here for item A2: a runtime that exits while its record remains does
**not** write a ledger entry. The session stays in `GET /board/v1` as
`stopped`. Only removal of the record writes a ledger entry.

Rationale:

1. One surface per record. `GET /board/v1` describes every record that exists,
   and the ledger describes only records that no longer exist. An `exited`
   entry would put the same session in both, with contradictory states.
2. Resume would falsify it. A stopped session can be resumed under the same
   `session_id` and `created_at`. A closed entry would then need retraction
   semantics that the append-only ledger does not have.
3. Nothing is lost. The ledger exists so the aggregator can catch up after
   downtime. An exited session's record is still present at catch-up, with
   `state: stopped`, `runtime_status`, and `updated_at`, so the aggregator sees
   the exit without a ledger entry.
4. No write point exists. Stopped status is derived at read time from the
   runtime probe. Writing `exited` would need a new exit watcher across every
   runtime kind, which is outside this program.

`exited` stays in the closed enum so that a later revision can emit it for a
case that meets these rules without a consumer-visible enum change.

### Messaging support

The daemon sets `messaging_supported` to `true` only when all hold:

- federation is configured on this daemon (`AGENT_SESSION_RELAY_URL`,
  `AGENT_SESSION_RELAY_TOKEN`, and `AGENT_SESSION_RELAY_INGRESS_TOKEN`, the
  same condition as `data.coordination.remote_messaging_supported`);
- `state` is `live`, `runtime_status` is `running` and `session_incarnation`
  is non-null;
- `coordination_mode` is not `off` and `coordination_available` is `true`.

The aggregator may additionally require its own registration check, so that
the aggregated value has the exact `agent-session.remote-peers.v1` meaning. The
value describes whether the target can receive, never whether the caller may
send. A cross-owner send is rejected unless the relay has an explicit allowance
for both owners. A board row never authorizes a message.

## Extensions

The v1 envelopes (`agent-session.board.v1`, `agent-session.board-closed.v1`,
and `agent-session.board-view.v1`) carry `extensions`, an array of strings
naming the additive capabilities the producer supports:

| Extension | Adds |
| --- | --- |
| `lineage.v2` | Record `role` and `lineage`; aggregator annotations `orphaned` and `subtree`; the `root` query filter. |
| `work.v1` | Record `work`. |
| `context_usage.v1` | Optional record `context_usage`; [raw context facts](session-context-usage-v1.md). |
| `launch_env.v1` | Record `launch_env`, the public non-secret launch switches. |
| `boot_recovery.v1` | Record `boot_recovery`, the last boot recovery receipt. |
| `unsubmitted_attempt.v1` | Record `unsubmitted_attempt`, the text-free composer occupancy signal. |
| `auth_recovery.v1` | Optional record `auth_recovery` and envelope `auth_recovery_summary` for Claude generation recovery. |
| `runtime_exit.v1` | Record `runtime_exit`, with bounded exit reason and explicit recovery action. |
| `terminal_activity.v1` | Record `last_terminal_activity_at`, the latest observed terminal activity timestamp. |
| `review_handoff_retention.v1` | `retained_for_review` on the operator closed feed and authenticated, unfiltered recovery views. |
| `programs.v1` | The daemon route `GET /board/programs/v1` and the aggregator view `programs` member. Named by the daemon snapshot only. |

A reader feature-detects from this list, never from the presence of a record
field, and ignores strings it does not know. A producer that predates an
extension omits the list, and its records carry no such field; a reader then
treats the field as `null`. Adding an extension never changes the schema
strings, so a deployed reader that requires the exact v1 strings keeps working.

## Daemon local snapshot

`GET /board/v1` returns the daemon's local `live` and `stopped` records.

- Authority: the server operator bearer (`AGENT_SESSION_TOKEN` or
  `--token-stdin`), unlike the open `GET /sessions`. Session capabilities are
  not accepted as a substitute.
- Envelope: the ordinary `cli.agent-session.serve.v1` success envelope with
  `data.machine` and `data.board`.

```json
{
  "schema_version": "agent-session.board.v1",
  "record_schema": "agent-session.board-record.v1",
  "machine": "host-a",
  "extensions": ["lineage.v2", "work.v1", "programs.v1", "context_usage.v1", "launch_env.v1", "terminal_activity.v1", "runtime_exit.v1", "boot_recovery.v1", "unsubmitted_attempt.v1", "auth_recovery.v1"],
  "generated_at": "2030-01-01T00:05:00Z",
  "ledger_cursor": "opaque",
  "records": [],
  "skipped_count": 0
}
```

`ledger_cursor` is the closed-ledger head read **before** records are
enumerated. Any record removed after that point therefore appears in
`GET /board/closed/v1?since=<ledger_cursor>`. A consumer uses it only as the
starting closed cursor when it holds none for that machine (first contact or
[Full resync](#full-resync)); otherwise it keeps advancing its stored cursor
from `next_cursor` and ignores `ledger_cursor`, because replacing a stored
cursor that is behind would skip entries. When the ledger head cannot be read
(lock timeout or untrusted store), the snapshot fails with
`board-ledger-unavailable` rather than omitting the cursor. Records are sorted by
`session_id` ascending. The route takes no filters: the aggregator filters.
A record whose projection fails (corrupt or unreadable) is omitted and counted
in `skipped_count`; it is never guessed. The aggregator treats a snapshot with
`skipped_count > 0` as incomplete for [Vanished records](#vanished-records).

## Programs

A session's `work.program` names a work-mode tracker issue. The daemon serves
the lanes of every program that a session on this machine names, so a board can
group sessions by lane without reading the forge itself.

`GET /board/programs/v1` has the authority and envelope of `GET /board/v1`,
with the result in `data.board_programs`:

```json
{
  "schema_version": "agent-session.board-programs.v1",
  "machine": "host-a",
  "generated_at": "2030-01-01T00:05:00Z",
  "programs": [
    {
      "ref": "owner/program#44",
      "url": "https://github.com/owner/program/issues/44",
      "title": "Program tracker",
      "state": "open",
      "fetched_at": "2030-01-01T00:04:00Z",
      "stale": false,
      "rows": [
        {"id": "A1", "title": "First lane", "reference": "owner/repo#2032", "done": false, "phase": "Phase 1", "after": [], "notes": null},
        {"id": "G1", "title": "Release gate", "reference": null, "done": false, "phase": null, "after": ["A1"], "notes": null}
      ]
    }
  ]
}
```

- `ref` is `owner/repo#N` for GitHub or `gitlab:group[/subgroup...]/project#N`
  for GitLab. The tracker lookup uses the full project path.
  `programs` lists the distinct programs named by this machine's
  sessions, sorted by `ref`, at most 16.
- A row is a lane when `reference` is set: its sessions are those whose
  `work.issues` contain that reference. A row without a reference is a gate.
  `after` lists the ids of the rows it waits for, and `done` is the tracker's
  tick. Rows come from `forge-cli issue tracker show`, which owns the tracker
  grammar; row findings are not served.
- The daemon reads each program through `forge-cli issue tracker show` (the
  binary named by `AGENT_SESSION_FORGE_CLI_BIN`, otherwise `forge-cli` on
  `PATH`) lazily when the route is read. A copy younger than five minutes is
  served without a read, concurrent reads share one refresh, and the last good
  copy is kept with `stale: true` when a refresh fails. A failed read counts
  as an attempt: it is not tried again before the five minutes pass. One
  refresh pass reads for at most 20 seconds in total, each read for at most 10;
  programs it does not reach keep their cached copy, marked `stale: true`. A program that was
  never read successfully is omitted, never guessed. Program refs and the
  tracker's public title, state, and rows are the only data served.
- The route answers `board-disabled` (HTTP 404) while the board is disabled.

An aggregator merges the programs of every machine by `ref`, keeping the newest
`fetched_at`, and adds them to its view as `programs`, restricted to the
programs that records visible to the principal name in `work.program`.

## Closed-session ledger

### Storage

The ledger is a private file `<state-dir>/board/closed-ledger.json`, schema
`agent-session.board-closed-ledger.v1` (new). `<state-dir>/board` is mode
`0700` and the file is `0600`, owned by the current user, not a symlink, and
canonically below the state directory, using the same trust checks as the
coordination root. Writes use atomic replace. One bounded lock (2-second
timeout, as for the coordination registry) serializes appends, pruning, and
reads.

```json
{
  "schema_version": "agent-session.board-closed-ledger.v1",
  "ledger_id": "uuid",
  "last_seq": 42,
  "entries": [{"seq": 42, "record": {}}]
}
```

`ledger_id` is a random UUID minted when the ledger file is created. `seq`
starts at 1 and increases by 1 per append under that `ledger_id`. Each
`record` is a [closed record](#closed-record-values).

### Closed record values

A closed record, whether written to the ledger or produced by the aggregator's
[Vanished records](#vanished-records) conversion, has:

- `state: closed`, and `closed_at` and `close_reason` as defined in
  [Field sources](#field-sources);
- `runtime_status: null` and `messaging_supported: false`, whatever the
  removed record last showed;
- every other field set to the last value the removed record held (for a
  vanished row, the last value the aggregator ingested).

Ledger entries do not store `machine`, because they are also written by CLI
processes that cannot see the serve identity. The daemon stamps each served
closed record with its own serve identity, as for snapshot records.

### Append

Every path that removes a session record through the shared logical deletion
appends exactly one entry after the removal commits: `deleted` for delete,
group cleanup, and `remove_console_record`; `archived` for archive and group
archive. The ledger is written whether or not the board is enabled, because
deletions also happen in CLI processes that cannot see daemon configuration;
gating the write would leave silent gaps. It is a private file and is exposed
only through the enabled routes.

A ledger failure never fails, delays, or rolls back the deletion. The failure
is recorded content-free, and the aggregator later classifies the record as
`vanished`. An unreadable, corrupt, or unsupported-version ledger file is
moved aside and replaced by an empty ledger with a new `ledger_id` at the
next append **or read**, under the ledger lock, so earlier cursors become
`board-cursor-expired` and reads recover without waiting for a deletion.

`board-ledger-unavailable` reports a lock timeout or an untrusted store
(wrong owner, mode, symlink, or location), which is never repaired automatically.
It also rejects a closed-ledger read that would return a retained record missing
`launch_env`: HTTP 503, no partial entries or replacement cursor. Repeated reads
fail the same way without rewriting, moving aside, or replacing the stored
history, ledger identity, or sequences. A cursor already past that record can
continue normally; ordinary retention still applies.

### Bound

An ordinary entry is at most 7 days old by `closed_at` and among the newest
256 entries within that window. Pruning runs on every append and read. A
consumer that missed evicted ordinary entries receives `board-cursor-expired`.

Closed records keep `role`, `lineage`, and `work`, so a tree view can show
recently closed children. A ledger entry written before those members existed
is served with them as `null`.

### Review handoff dependencies

The operator publishes a complete snapshot at
`<state-dir>/board/review-handoff-coordinators.json`, atomically replaced as a
private, user-owned regular file with mode `0600`, one link, and a 1 MiB size
limit. The snapshot contains the unique `sha256:<64 lowercase hex digits>`
coordinator digests of the latest verified handoffs on open pull requests,
including handoffs where control has returned to the coordinator. The digest
hashes the session ID without the machine suffix. A complete scan replaces the
previous set, including with an empty set. After a failed or incomplete scan,
the publisher leaves the last complete snapshot in place. PR closure or
ownership transfer releases an old digest when the last open handoff stops
referencing it. A missing file means an empty set. An invalid or untrusted
snapshot returns `board-ledger-unavailable` without pruning the ledger.

```json
{
  "schema_version": "agent-session.board-review-handoff-coordinators.v1",
  "coordinator_digests": []
}
```

Pruning preserves an existing matching `deleted` or `archived` closed entry
with a readable `closed_at`, even when its age or sequence falls outside the
ordinary bounds. The entry keeps its original sequence, close reason, and
timestamps. Reads stamp the original serving machine as for ordinary entries.
The stored ledger still has a 16 MiB byte bound. Once released, an entry is
eligible for ordinary pruning. A dependency cannot restore a pruned entry or
authorize a review action.

### Read

`GET /board/closed/v1?since=<cursor>` returns retained entries with `seq`
greater than the cursor's, in ascending `seq` order. Omitting `since` returns
every retained entry. Authority and envelope match `GET /board/v1`, with the
result in `data.board_closed`:

```json
{
  "schema_version": "agent-session.board-closed.v1",
  "record_schema": "agent-session.board-record.v1",
  "machine": "host-a",
  "extensions": ["lineage.v2", "work.v1", "context_usage.v1", "launch_env.v1", "review_handoff_retention.v1"],
  "generated_at": "2030-01-01T00:05:00Z",
  "entries": [{"cursor": "opaque", "record": {}}],
  "next_cursor": "opaque",
  "retained_for_review": []
}
```

- A cursor is opaque. Consumers store and return it and never parse it. It
  binds `ledger_id` and `seq`.
- `next_cursor` is the cursor of the last returned ordinary entry, or the
  ledger head when none is returned. It is always valid for the next request,
  including on an empty ledger.
- Order is by `seq` only. `closed_at` is wall-clock time and is not a
  guaranteed ordering key.
- The ordinary `entries` array holds at most 256 entries. There is no
  pagination in v1.
- `retained_for_review` is the full current subset of source entries referenced
  by open handoffs, including ones still within ordinary retention. It uses
  the same entry shape and sequence order. It is independent of `since` and
  does not advance the ordinary feed cursor or fill gaps in that feed.
- A malformed cursor (not one this daemon could have issued) fails with
  `board-cursor-invalid` (HTTP 400). This is the only invalid case.
- A well-formed cursor fails with `board-cursor-expired` (HTTP 410) when its
  `ledger_id` differs from the current one, when its `seq` is ahead of the
  ledger head (for example after the file was restored from an older copy),
  or when entries after it were pruned. The `ledger_id` comparison runs
  first. Every expired case sends the consumer to [Full resync](#full-resync).

### Full resync

On `board-cursor-expired` the consumer discards its cursor and resynchronizes:

1. `GET /board/closed/v1` without `since`, applying every retained entry and
   storing its `next_cursor`;
2. `GET /board/v1`, replacing its whole view of that machine's live and
   stopped records;
3. applying [Vanished records](#vanished-records) to any row it held for that
   machine that is in neither response.

An aggregator serving retained review evidence must consume this complete
authenticated subset or apply the same complete dependency snapshot to its
existing authenticated closed rows. It must release records to ordinary
retention when the last dependency ends, preserve the serving machine and
original timestamps, and keep the evidence outside the ordinary query window
and anonymous results. Review evidence in the authenticated board view uses
`retained_for_review` as an array of records under the same principal and
source-freshness rules as the rest of the board. Missing or synthetic rows
cannot supply evidence. Provider and review authorization remain the recovery
consumer's responsibility.

## Relay route

`GET /sessions/{id}/board/v1?state=&since=&repo=&machine=&root=` forwards a board
query from a managed session to the aggregator.

- Authority: the current local session capability in
  `Authorization: Bearer`, exactly as `GET /sessions/{id}/messages/peers/v1`.
  The daemon authenticates the exact current incarnation. Operator authority is
  not a substitute.
- Configuration: the existing federation values `AGENT_SESSION_RELAY_URL` and
  `AGENT_SESSION_RELAY_TOKEN`. The daemon calls
  `GET {AGENT_SESSION_RELAY_URL}/api/coordination/board/v1` with the relay
  token as bearer, forwarding the five filters unchanged and adding
  `source_session_id` and `source_incarnation`, as peer discovery does. The
  board adds **no new secret**: the ingress token keeps its existing meaning
  and is not used by board routes, and the existing rule that the operator
  token differs from both relay tokens still applies.
- Result: the raw `agent-session.board-view.v1` JSON from the aggregator,
  after the daemon checks its `schema_version`. Failures use the serve error
  envelope.
- With federation unconfigured, the route fails with `board-relay-disabled`
  (HTTP 409) and makes no network call. An aggregator
  [scope refusal](#principal-scope) keeps its own code and the workspace data
  exit class: a 403 `ownership-unknown` or `machine-forbidden` fails with that
  code and a fixed message (HTTP 422), and a 409 `session-incarnation-conflict`
  fails with that code (HTTP 409). Any other
  aggregator 401 or 403 fails with `board-relay-unauthorized` (HTTP 502). An
  aggregator 400 whose
  [failure body](#aggregator-failures) carries `error.code`
  `board-query-invalid` is passed through as `board-query-invalid` (HTTP 400),
  forwarding `error.message` when it is a bounded single-line string and a
  fixed message otherwise. Network failure, any other non-success status or
  code, an unreadable failure body, or an unexpected success schema fails with
  `board-relay-unavailable` (HTTP 502).
- A 409 `session-incarnation-conflict` forwards the aggregator's
  `error.message` and its hint (`error.hint`, else `error.details.hint`).
  Each is untrusted: escape sequences and control characters are removed and
  the text is capped at 256 bytes. A message with nothing left uses a fixed
  message, and a missing hint stays absent. The hint travels as
  `error.details.hint` on the route and as the CLI error hint.
- No lock is held across the network call. The CLI never reads relay
  secrets; it reaches this route only through the private
  `coordination/daemon-endpoint.json`, as federated messaging does.

## Aggregator query contract

The deployment's aggregator implements
`GET /api/coordination/board/v1`. This section is the contract the daemon
relay route and the CLI rely on. Aggregator storage and ingestion scheduling
are outside this contract.

### Ingestion obligations

- Ingest from every configured machine, including machines with no relay
  configuration, using `GET /board/v1` and `GET /board/closed/v1` with that
  machine's operator bearer.
- Keep one opaque closed cursor per machine, advanced only from
  `next_cursor`, and follow [Full resync](#full-resync) on
  `board-cursor-expired`. A `ledger_id` change always surfaces as
  `board-cursor-expired`; the aggregator never parses a cursor.
- Bind each response to the configured machine it was fetched from. A
  snapshot or closed read whose envelope `machine`, or any record `machine`,
  differs from that configured name is a failed ingestion attempt and is not
  applied.
- Treat a machine as unavailable when its last ingestion attempt failed or its
  last success is older than the aggregator's freshness window. Retain its
  `last_seen_at` (time of the last successful snapshot).

### Vanished records

A row becomes a [closed record](#closed-record-values) with
`close_reason: vanished` only when all hold:

- its machine is available;
- the row is absent from two consecutive successful snapshots taken at least
  60 seconds apart;
- no ledger entry for the same `(machine, session_id, created_at)` arrived
  through a closed-ledger read that started after the first of those
  snapshots.

The two-snapshot rule covers a deletion whose ledger append has not landed
yet. `closed_at` is the time of the first snapshot that lacked the row. A row
never vanishes while its machine is unavailable. If a vanished row reappears
with the same identity, the aggregator restores it. A later ledger entry for
the same identity replaces `vanished` with the ledger reason.

### Query

`GET /api/coordination/board/v1` requires the relay bearer of a configured
source machine. `source_session_id` and `source_incarnation` identify the
caller, and the aggregator scopes the result to the principal that owns that
session, as described in [Principal scope](#principal-scope).

| Parameter | Values | Default | Rule |
| --- | --- | --- | --- |
| `state` | `live`, `stopped`, `closed`, `all` | `all` | Exact match on record `state`. |
| `since` | duration `<n><unit>`, unit `m`, `h`, `d`, `w`, or `mo` (31 days) | the configured retention | Keeps `stopped` rows by `updated_at` and `closed` rows by `closed_at` within the window. `live` rows are always kept. |
| `repo` | string | none | Exact, case-sensitive match on `repo_name`. |
| `machine` | string | none | Exact match on `machine`. |
| `root` | session id | none | Only the session tree of that root: each record whose `session_id` is the id, and every record whose parent chain reaches one of them. Each step of the chain follows `lineage.parent` to the record with the same `(session_id, created_at)`, so a session that reuses the id with a new `created_at` is a different root; the chain ends at a parent that is not in the view, or after 64 steps. When no record in the view carries the id (the root runs on a machine outside the view, or left the closed ledger), its `created_at` is unknown, so a record is selected when the parent reference that ends its chain names the id. Needs `lineage.v2`. |

`since` is capped by the aggregator's configured retention. The default
retention is `3d`, and a deployment may configure `7d`, `2w`, or `1mo`
(31 days, the maximum). A larger `since` is clamped, not rejected. An unknown
parameter, repeated parameter, or invalid value fails with
`board-query-invalid` (HTTP 400).

### Aggregator failures

Aggregator failures use the same JSON error body as the existing federation
edge routes (for example `/api/coordination/peers/v1`): the stable code at
`error.code` and an optional bounded, single-line `error.message` that never
echoes a token, capability, or absolute path. A missing or invalid relay
bearer is HTTP 401 or 403.

### View

```json
{
  "schema_version": "agent-session.board-view.v1",
  "record_schema": "agent-session.board-record.v1",
  "extensions": ["lineage.v2", "work.v1", "context_usage.v1", "launch_env.v1"],
  "generated_at": "2030-01-01T00:05:00Z",
  "retention": "3d",
  "effective_since": "2029-12-29T00:05:00Z",
  "since_capped": false,
  "machines": [
    {"machine": "host-a", "available": true, "last_seen_at": "2030-01-01T00:04:55Z"},
    {"machine": "host-b", "available": false, "last_seen_at": "2029-12-31T22:10:00Z", "failure": {"class": "http-status", "status": 401, "since": "2029-12-31T22:11:00Z"}}
  ],
  "records": [],
  "truncated": false
}
```

- `machines` lists every configured machine, sorted by `machine`, whether or
  not the `machine` filter matches it. An unavailable-machine projection is
  `machine`, `available: false`, and `last_seen_at` (null if never seen),
  plus the optional `failure` member below. An available-machine projection
  is `machine`, `available: true`, and `last_seen_at`, with no `failure`.
- `failure` is present only while the last read attempt of that machine
  failed, and only with `available: false`. A good read removes it. A failed
  attempt already makes a machine unavailable at once; that rule does not
  change. A machine that is unavailable only because its last success is too
  old has no `failure`.
  `failure` has `class`, `since`, and, only for `http-status`, `status`:
  - `class` is one of `http-status`, `timeout`, `connection`,
    `response-too-large`, or `invalid-body`.
  - `status` is the HTTP status of the failed read. It is present only when
    `class` is `http-status`.
  - `since` is the time when the current run of failures began. Another
    `class` or `status` starts a new run. A restart of the aggregator does
    not.
  `failure` carries no raw error text, URL, or address: only the class, the
  optional status, and the run start.
- Readers ignore unknown members of a machine entry, including an unknown
  `class` value in `failure`. They judge a machine by the named members
  above and never reject an entry for an extra member.
- `last_seen_at` remains the time of the last successful snapshot, also when
  `failure` is present. A failed attempt must not advance it: the
  review-handoff check relies on it to tell a fresh machine from a stale
  one.
- An unavailable machine contributes no `live` or `stopped` rows, because they
  cannot be verified. Its already ingested `closed` rows remain.
- `records` are sorted by state (`live`, then `stopped`, then `closed`), then
  by `updated_at` (for `live` and `stopped`) or `closed_at` (for `closed`),
  newest first, then by `machine` and `session_id` ascending.
- At most 1024 records are returned; `truncated: true` reports that more
  matched.
- A view whose `extensions` name `programs.v1` also carries `programs`, the
  merged [Programs](#programs) list; a view without the extension has no
  `programs` member.
- `retention` is the aggregator's configured retention (`3d`, `7d`, `2w`, or
  `1mo`). `effective_since` is the start of the window actually applied.
  `since_capped` is `true` exactly when the requested `since` was longer than
  `retention` and was clamped to it.

### Since beyond retention

A `since` longer than the configured retention is clamped and reported with
`since_capped: true`; it is not an error. v1 defines no `retention-exceeded`
failure code, and an aggregator must not return one. A consumer that needs to
know the real window reads `retention` and `effective_since`.

### Aggregator annotations

An aggregator view may add one optional member to each record:
`console_owner` (string or null), the aggregator's display label for the
deployment principal that owns the session. It is an annotation, not a
board-record field:

- daemons and CLI local mode never emit it; the relay route passes it through
  unchanged when the aggregator sends it;
- absence and `null` both mean unknown;
- it is display-only. It never authorizes a message, and a consumer must not
  infer from it, or from `messaging_supported`, that the caller may message
  the session. `message send` ownership checks decide that.

Whether an aggregator populates it is the aggregator's choice.

With `lineage.v2` an aggregator view, and CLI local mode for its one machine,
may add two more annotations:

- `orphaned` (bool): `true` on a non-closed record whose `lineage.parent` is a
  closed record, or is absent from every live machine. A record with no parent
  is not orphaned. A closed parent still links its children into the tree; an
  absent one ends their parent chain. CLI local mode sees one machine, so it
  judges only a parent that is closed or named with that machine's label; a
  parent on another machine is never reported as missing from here.
- `subtree` (`{live, stopped}`): on a record with a `null` parent, or a
  session without lineage that other records name as their parent, the number
  of other non-closed records whose parent chain (as for the `root` filter)
  reaches it.

Both are display-only and never authorize anything. Like `console_owner`, a
daemon never emits them; the relay route passes them through unchanged.

### Principal scope

The aggregator stores every record from every configured machine, whoever
owns it, and applies retention to all of them. Scoping happens when a view is
built, for one principal:

- The view names only machines in that principal's machine allowlist, in
  `machines` and in `records`. Any other configured machine is not mentioned,
  not even as unavailable, and a `machine` filter naming it returns no
  records, exactly like a machine that does not exist.
- The view returns only records whose session the aggregator's ownership
  store attributes to that principal. A session it cannot attribute is hidden
  on every machine.
- The filter applies before the record limit, so other principals' rows never
  set `truncated`. `since_capped`, `retention`, and the record schema are
  unchanged.
- On the relay route the principal is the owner of the exact calling session
  (`source_session_id` and `source_incarnation` on the relay's machine). A
  caller the aggregator cannot scope is refused and receives no view:
  `ownership-unknown` (403) when no owner is known, `session-incarnation-conflict`
  (409) when the owner is known for another incarnation, and
  `machine-forbidden` (403) when the aggregator does not permit a board view
  from the relay's machine, for example because the owner may not use it.
- A deployment with a single operator and no principals may serve the
  unscoped view.

### Console UI surface

An aggregator may also serve the same `agent-session.board-view.v1` object to
its own user interface behind its normal user authentication, with the same
filters, clamping, failure codes, and principal scope, using the
authenticated user's principal. The route
path, its response envelope, and how the aggregator advertises that the route
exists are the aggregator's own API and are outside this contract. The daemon
and CLI never call that route.

## CLI

```text
agent-session board [--service ID --service-generation GENERATION --credential-file PATH] [--state live|stopped|closed|all] [--since <dur>] [--repo <name>] [--machine <name>] [--root <session-id>] [--format text|json]
```

Filters have the meanings in [Query](#query). `--state` defaults to `all`;
an omitted `--since` means the full retained window of the source.

### Service board relay

Both `board-read-only` and `mailbox` service generations can query the
federated view with `--service`,
`--service-generation`, and `--credential-file`. The local daemon requires a
direct loopback request and checks the mailbox admission and exact generation.
It forwards only the service selectors and filters to
`GET /api/coordination/board/service/v1`, using its relay bearer; the service
credential never leaves the daemon.

The aggregator must bind those selectors to the relay machine and a service
admission, scope the view to its permitted owners and target machines, and return the board v1 view. The grant is separate
from mailbox relay and Console-start grants and is refused by default. It binds service ID,
exact generation, and permitted source machines to the relay bearer.

Machines configured inactive are omitted from both `machines` and `records`;
a view alone cannot distinguish them from machines outside the grant. Granted
active machines that are unreachable or stale remain in `machines` with
`available: false`. An out-of-grant `lineage.parent` or `lineage.opener` is
null. The client accepts those redacted records. A grant
mismatch returns `board-service-denied` (HTTP 403). The existing Console
start reconciliation query has different, narrower semantics.

The service result has `mode: federated`. Inspect `machines[].available` and
`machines[].last_seen_at` to recognize an unavailable or stale machine, and
`truncated` for the record limit. Local service admission failure returns
`board-service-unauthorized` with `retryable: false` and
`next_action: request_service_admission`. Disabled federation, an
unreachable daemon or aggregator, an unsupported route, and an invalid view
are errors. The service query never falls back to a local board and does not
return message bodies or grant mutation authority.

### Mode selection

- **Relay mode** when the CLI runs in a managed session (trusted
  `AGENT_SESSION_ID` and `AGENT_SESSION_CAPABILITY_FILE`), the daemon endpoint
  file exists, and `GET /sessions/{id}/board/v1` succeeds.
- **Local mode** otherwise: no managed identity, no daemon endpoint, or the
  daemon answers `board-disabled` or `board-relay-disabled`. That is the case
  "no relay is configured".
- Any other relay failure is returned as that error. The CLI never falls back
  to local mode silently, because a local view would present one machine as
  the whole deployment. A daemon that does not answer behind an existing
  endpoint file is such a failure (`board-relay-unavailable`), and so is a
  claimed managed identity (`AGENT_SESSION_ID` with a capability file) that
  fails authentication while the endpoint exists, which keeps its own code
  (for example `coordination-unauthorized`). The CLI
  forwards the daemon's `error.code` and `error.message` when each is a
  bounded, single-line string, and `board-relay-unavailable` with a fixed
  message otherwise.

Local mode builds the same records as `GET /board/v1` from the local state
directory, adds closed rows from the local ledger, and applies the filters
itself. Because a CLI process cannot see daemon configuration, local mode
takes `machine` as the [list label](#list-machine-label) does and
always emits `messaging_supported: false`. `machines` has one available entry for the local machine, `retention`
is `7d` (the ledger bound), and `since` is clamped to it.

An unfiltered local view requested by a verified managed session includes the
current review-evidence records in `retained_for_review`. The ordinary
`records` list remains subject to the usual window and limits. Recovery
checks both lists together so that matching live or contradictory lifecycle
evidence can still veto takeover.

### Output

JSON uses the `cli.agent-session.board.v1` envelope:

```json
{
  "schema_version": "cli.agent-session.board.v1",
  "ok": true,
  "data": {"mode": "relay", "board": {"schema_version": "agent-session.board-view.v1"}}
}
```

`data.mode` is `local` or `relay`, or `federated` for a `--service` query,
which does not go through [Mode selection](#mode-selection). `data.board` is
always an `agent-session.board-view.v1` object.

Text output prints the mode, then one line per unavailable machine, then one
line per `auth_recovery_summary` entry, then one line per record with state, machine,
session ID, repo name, turn phase, age of `last_progress_at` (or of
`phase_changed_at` when absent), and title. The caller's own session (same
`session_id` and `session_incarnation`) ends with `(this session)`; any other
record with `messaging_supported: true` ends with its `message send` target,
`send: --to-machine <machine> --to <session_id> (incarnation <session_incarnation>)`.
A record on the viewer's own machine omits `--to-machine` because that send uses
the local mailbox: `send: --to <session_id> (incarnation <session_incarnation>)`.
The target names the exact identifiers and is omitted when one cannot be
printed exactly (whitespace, control characters, or over 256 bytes). Other
text truncates for width and never prints `summary` or `console_owner`.

When `turn_state.phase` is `working` and `turn_state.diagnostic.reason` is
`codex_progress_quiet` with a valid `quiet_since`, text output renders the
turn phase column as `quiet(since <quiet_since>)` instead of plain `working`.
The timestamp marks the last progress or turn start. Mailbox delivery
checks the provider turn and empty composer separately, as described in
[Codex quiet projection](../turn-state-contract.md#codex-completion-recovery-and-quiet-projection).

Usage errors exit 64, data and contract errors use the workspace data exit
code, and runtime, storage, and relay failures use the runtime exit code, as
in coordination v1.

## Schemas

| Schema | Carried by |
| --- | --- |
| `agent-session.board-record.v1` | Named in `record_schema` of every envelope below |
| `agent-session.board.v1` | `data.board` of `GET /board/v1` |
| `agent-session.board-closed.v1` | `data.board_closed` of `GET /board/closed/v1` |
| `agent-session.board-programs.v1` | `data.board_programs` of `GET /board/programs/v1` |
| `agent-session.board-closed-ledger.v1` | Private ledger file only; never served |
| `agent-session.board-review-handoff-coordinators.v1` | Private operator dependency snapshot; never served |
| `agent-session.board-view.v1` | Aggregator query, relay route (raw), and CLI `data.board` |
| `cli.agent-session.board.v1` | CLI JSON envelope |

Unsupported schema versions fail closed. Consumers ignore unknown additive
fields on envelopes and records, but a record field listed above never changes
type within v1.

## Stable failure codes

| Code | HTTP | Where |
| --- | --- | --- |
| `board-disabled` | 404 | Daemon board and relay routes when the board is disabled; the service board route answers `board-relay-unavailable` instead |
| `board-query-invalid` | 400 | Aggregator query, relay route, CLI filter validation |
| `board-cursor-invalid` | 400 | Closed-ledger read with a malformed cursor |
| `board-cursor-expired` | 410 | Closed-ledger read; triggers [Full resync](#full-resync) |
| `board-ledger-unavailable` | 503 | Snapshot or closed-ledger read on lock timeout or untrusted store; closed-ledger read that would return a record missing `launch_env` |
| `board-relay-disabled` | 409 | Relay route with federation unconfigured |
| `board-relay-unavailable` | 502 | Relay network failure, non-success, or unexpected schema |
| `board-relay-unauthorized` | 502 | Aggregator rejected the relay credential |
| `ownership-unknown` | 422 | Relay route; the aggregator cannot attribute the calling session |
| `machine-forbidden` | 422 | Relay route; the aggregator does not permit a board view from this machine |
| `board-service-unauthorized` | 401 | Service board route; local service admission failed |
| `board-service-denied` | 403 | Service board route; the aggregator refused the grant |

Relay capability failures reuse `coordination-unauthorized` and
`session-incarnation-conflict`; an aggregator `session-incarnation-conflict`
refusal is passed through as the same code (HTTP 409). The CLI exits with the
workspace data exit code for all four. Missing operator bearer on the daemon
routes reuses the existing serve authentication failure. Errors never echo a
token, capability, cursor internals, or absolute path.

## Validation matrix

Implementation items must cover:

- every field source in [Field sources](#field-sources), including `null`
  `title_state`, absent `turn_state`, and unknown upstream `turn_state` fields
  being dropped;
- the exact record key set and allowlisted `turn_state` subkeys, on a fixture
  where every excluded `SessionView` field is populated, with unavailable
  values `null` rather than omitted;
- `cwd` home-relative projection, including a `cwd` outside home projecting
  `null`;
- the `live` and `stopped` mapping for every `SessionView.status` value;
- a corrupt record omitted from the snapshot and counted in `skipped_count`,
  with the other records still returned in order;
- `GET /board/v1` and `GET /board/closed/v1` rejecting a missing operator
  bearer and a session capability, and the relay route rejecting operator
  authority;
- a disabled board: all three routes return `board-disabled`, and existing
  list, glance, work-context, broker, and mailbox outputs are byte-identical;
- ledger append for delete, archive, group cleanup, group archive, and
  `remove_console_record`, including a CLI-process delete while the board is
  disabled, and no entry on runtime exit;
- a CLI-written ledger entry served by a daemon whose `--machine` differs from
  the short hostname carrying the daemon's `machine`;
- a ledger entry for a session deleted while running carrying
  `runtime_status: null` and `messaging_supported: false`;
- ledger failure not failing deletion, and a corrupt or unsupported-version
  ledger replaced with a new `ledger_id` on read as well as on append;
- the snapshot `ledger_cursor` read before enumeration: a record removed
  between the two steps (through a test hook, not timing) appears in
  `GET /board/closed/v1?since=<ledger_cursor>`;
- current closed-record producer to reader round trips with empty and populated
  `launch_env` maps; a missing member rejected without rewriting history,
  stable repeated reads, and a cursor past the rejected record continuing;
- the 7-day and 256-entry bounds, cursor order, an empty-ledger `next_cursor`
  round trip, `board-cursor-invalid` only for a malformed cursor, and
  `board-cursor-expired` after pruning, after a `ledger_id` change (checked
  before the `seq` bound), and for a same-ledger cursor ahead of the head;
- relay route capability authentication, `board-relay-disabled` without a
  network call, and error mapping, including an aggregator
  `error.code` `board-query-invalid` passed through and any other failure
  mapped to `board-relay-unavailable`;
- CLI mode selection, including no silent fallback on relay failure, local
  mode `machine` and `messaging_supported: false`, local mode clamping `since`
  to `7d` with `since_capped`, a relay view carrying `console_owner` passing
  through, and text and JSON golden output.

### Public launch environment extension

`launch_env.v1` advertises the additive `launch_env` record member: an object
of approved non-secret runtime switch names and their string values. Missing
session metadata projects as `{}`. Values are validated against the daemon's
configured launch allowlist before projection; malformed or unapproved stored
metadata projects as `{}`. The same map appears in `list --format json` and
session create/resume views. Current closed-record producers always capture this
validated projection at close time, including an explicit `{}` for an empty map.
Closed-ledger reads preserve that captured map; a retained record missing the
member is rejected as described under [Closed-session ledger](#closed-session-ledger).
This field never includes ambient environment variables.

## Saved draft event

Local live snapshot records optionally carry `stale_draft`, the most recent
`stale_draft_stashed` event: `draft_id`, `saved_at`, `session_id`, `bytes`, and
`cleared`. `saved_at` is the save timestamp; `session_id` names the owning session.
It names the durable draft without exposing its text. See
[saved stale drafts](stale-drafts-v1.md) for the authenticated list/read path.
This event does not change the board status vocabulary.
