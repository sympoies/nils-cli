# Lifecycle incident evidence

`agent-session` keeps a private, bounded lifecycle journal separate from pane
logs. Read it without a live runtime, broker, or serve daemon:

```sh
agent-session logs --lifecycle SESSION_ID --tail 120 --format json
```

The journal lives below the configured state directory at
`lifecycle/SESSION_ID/`. `current.jsonl` and `previous.jsonl` each hold at most
256 KiB; rotation replaces the oldest segment under a per-session lock. Records
remain available after session deletion. This is a rolling incident journal,
not an unlimited audit archive. The default read returns the latest 120 records,
with a maximum of 1,000. Files are owner-only; untrusted or linked journal paths
are refused. Journal write failures emit `lifecycle-journal-unavailable` without
replacing the original lifecycle result.

Each record contains a timestamp, operation, CLI/serve/controller caller, caller
session ID when available, executable version and path, target session,
incarnation and generation, and success or a typed error with its failing proof
step. Read `result.proof_step` to distinguish incarnation fences, fresh
heartbeats, runtime stopped proof, capability checks and operation quiescence.
For a close that found surviving processes on the observed runtime,
`result.reason` records the fixed `process-still-running` discriminator.
The journal omits error details and replaces dynamic error messages with a fixed
summary because provider errors may contain private input. Static audited
refusal messages are preserved. It never records prompts, terminal output,
provider arguments, account names, or capability contents.

Startup authority receipts use the same `agent-session.lifecycle.v1` record
envelope. Their operation is `startup-cause`; `result` carries the common
`code`, fixed `message`, and `proof_step` fields plus a bounded `cause` object
with operation, stage, retryability, and account-binding state/revision. The
receipt uses caller kind `controller` and a null `exit`, because it records a
failed TUI request before the launcher has an exit status. The additive cause
fields preserve details without changing the common record shape.

When a replacement exits before restart observes readiness, find the
`startup-cause` row for the generation and incarnation in the restart receipt.
Its `result.cause` contains only `operation` (`restart`), `stage` and `code`.
For plain tmux, `runtime` with `agent-binary-unavailable` means the launcher
could not resolve the provider. Other launch failures, such as a missing
interpreter, report `runtime` with `startup-exited`. A provider that ran and
exited reports `provider_client` with `provider-client-exited`. Codex app-server
keeps its own startup stages, including `app_server` and `proxy`.

Read the matching `exit-observed` row for the wrapper status. Status 127 alone
does not identify a missing executable. Manual resume replaces the startup
files and leaves earlier journal rows in place until rotation.

Start/run, provider-history import, resume, delete/archive, account switch,
broker adopt/reconcile and broker stop attempts are recorded. Serve records the final HTTP outcome for
create, import, resume, history resume, account switch, archive, delete and
state-changing maintenance actions. Maintenance uses the requested action name,
including `terminate_runtime_then_resume` and `terminate_runtime_then_delete`.
A refusal records the request, without implying that a runtime stopped.

For resume, history resume, account switch, archive, delete and state-changing
maintenance actions, serve finishes authenticated dispatch and records the
outcome even if the client disconnects. Create and import run in the request
handler. A disconnect can prevent their final HTTP row, and early bearer
rejections on that handler do not enter the refusal journal.

The wrapped operations above share one private journal for failed bearer
checks at `lifecycle/.refusals/` under the state directory. Serve returns the
rejection without waiting for disk I/O. A single writer processes up to 128
queued rows per server. When the queue is full, serve drops new refusal rows.
A missing row therefore cannot rule out an attempted request.

Read `previous.jsonl` then
`current.jsonl` there. Each segment holds at most 256 KiB and rotates independently
of session logs. These rows identify the caller as `unauthenticated` and ignore
forwarded identity. The requested ID is an unverified label. Serve records
`redacted` for IDs longer than 128 bytes, IDs containing anything outside ASCII
letters, digits, hyphens and underscores, and IDs matching the supplied bearer
or a configured server token.

The daemon authenticates one machine bearer. Its `caller.principal` is
`machine-operator`. A trusted edge must
strip incoming identity headers and set `X-Agent-Session-Edge-Principal` to its
own name and optionally `X-Agent-Session-End-Principal` to its authenticated
user. The journal stores these assertions as `caller.edge_principal` and
`caller.end_principal`. Only the machine bearer authenticates the assertions.
They grant no permissions. Each name must be a single value of 1–64 ASCII
letters, digits, dots, hyphens or underscores. An absent or invalid edge name
suppresses both fields. Without forwarding, callers sharing the same bearer
cannot be distinguished.

The HTTP error envelope preserves the
engine's original error code and message. The archive run before a delete,
archive, clear, account switch or move stop is a separate `archive-reconcile`
row; its failure does not mean that the operation failed. Failed runtime creation returns an
error envelope instead of a successful stopped-session response; retained
session diagnostics remain available through the normal session read routes.

The launch wrapper reports observed exit status. The app-server control owner
also records a `provider-close` row with fixed `app-server-close` reason for its
exact runtime; provider error text stays out of that row. Session views combine
those rows with the exact generation's stop evidence into `runtime_exit` and an
explicit Resume action. See
[unexpected provider exit](session-lifecycle.md#unexpected-provider-exit).

Inventory and controller probes can record an exit when the wrapper cannot
report. If a tmux inventory lacks a session, `list` checks the recorded pane
process. A live pane or an inconclusive process probe leaves the status
`unknown` without creating an exit record. A confirmed exit retains the
exit-status marker when available. Otherwise the reason is `runtime-disappeared`
unless the journal records a successful CLI or serve stop for that runtime.

If the same launch and generation are later confirmed alive, the inferred
`runtime-disappeared` row remains in the journal for diagnosis. Its marker
is cleared so the original turn state is visible and a later exit can be
recorded. Explicit wrapper exits and operator stops remain authoritative.

Broker release is a separate `broker-stop` operation and does not identify an
operator stop. For sessions stopped before journaling began, missing records cannot
identify the actor or distinguish an external stop from an unrecorded stop. Unknown exit status, signal,
and actor stay null. A lost heartbeat records a broker degradation transition,
not an invented process exit. Absence of a lifecycle exit record does not prove
that a runtime remains alive: a stopped controller cannot observe its own loss.

During an incident, compare the refused operation's proof step with the current
`agent-session broker status --session SESSION_ID` and `agent-session diagnose`
output. A journal record is diagnostic evidence; it does not grant capability
or authorize a runtime replacement.
