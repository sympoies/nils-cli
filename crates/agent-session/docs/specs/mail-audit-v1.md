# Mail Audit v1

## Scope and authority

`agent-session message audit` is a read-only owner metadata projection for one
configured machine and state root. It lists overdue unread mail, overdue reply
obligations, unresolved mail targeting stopped/missing sessions or old
incarnations, source federation
queue failures, and failed/uncertain notification receipts. It includes all
owners present in that root; session capabilities do not authorize this query.
The local CLI relies on owner filesystem access, like the session board.

`GET /coordination/messages/audit/v1` exposes the same projection under the
existing daemon operator bearer authentication. A session capability alone is
rejected. The endpoint does not grant remote aggregation or collaborator
access; an upstream operator service must separately authorize its callers.

Bodies, body sizes/hashes, tokens, capability digests, idempotency keys/outcomes,
paths, session titles, forwarding content and transcripts are absent. Reduced
read types skip bodies and secret fields when parsing the private stores.
Reason and state fields are allowlisted, with unknown reasons replaced by
`unknown` (notification reasons use `notification-state-invalid`). Queries do
not mark read/acknowledged, normalize receipts, renew brokers/claims, compact,
clean expired records, or persist cursors. They never contact remote hosts.
Resolve/transfer actions and aggregate collectors are outside this contract.

## Query

```sh
agent-session message audit --older-than 300 --limit 50 --format json
agent-session message audit --include-healthy --format json
agent-session message audit --mailbox-state unread --include-healthy --format json
```

| CLI flag / HTTP parameter | Default | Meaning |
| --- | --- | --- |
| `--older-than` / `older_than` | `300` | Integer seconds; age must be strictly greater. Zero is supported. |
| `--limit` / `limit` | `50` | Records per page, `1..=100`. |
| `--cursor` / `cursor` | absent | Resume with the same machine, threshold, healthy and mailbox-state filters. |
| `--include-healthy` / `include_healthy` | `false` | Include all retained metadata, including successful source delivery receipts and acknowledged/expired inbox rows, for joining observations. |
| `--mailbox-state` / `mailbox_state` | absent | Restrict records to one projected `mailbox_state`: `unread`, `read`, `acknowledged`, `expired`, or `transferred`. The filter applies query-side before pagination, so a caller that needs only one state reads the matching records without paging the whole mailbox. Source-only records carry no mailbox state and are excluded while the filter is active; `--include-healthy` still decides whether matching healthy records appear. |

CLI output has the normal `cli.agent-session.message-audit.v1` success/error
envelope. The HTTP route uses the daemon's normal envelope. Both put the
`agent-session.mail-audit.v1` projection under `data`. Parsed range errors, invalid cursors and unsupported
`mailbox_state` filters return `mail-audit-query-invalid` (CLI usage error / HTTP 400). CLI syntax/type errors
retain the standard `parse-error` code; malformed HTTP query values use
`mail-audit-query-invalid`. The
HTTP route rejects unknown query fields. Operator auth failures follow the
existing daemon 401/503 behavior.

Machine identity follows existing configuration (`AGENT_SESSION_MACHINE` and
local identity fallback for the CLI; `serve --machine` for the daemon). Run the
CLI with the same configured identity as the daemon when combining observations.
One root is one observation; collectors own root coverage and offline reporting.

## Projection schema

Fields below are present unless explicitly marked optional. Unknown or
inapplicable scalar values are JSON `null`; unknown observation states are the
string `unknown`.

| Top-level field | Type / meaning |
| --- | --- |
| `schema_version` | `agent-session.mail-audit.v1` |
| `machine` | Configured machine identifier |
| `snapshot_at`, `observation_finished_at` | UTC RFC3339 timestamps delimiting this page's observation interval |
| `older_than_seconds` | Effective threshold |
| `partial` | Boolean; one or more store sources could not be observed |
| `sources` | `inbox`, `notifications`, `outbox`: each `available`, `invalid`, `unsupported`, or `unavailable` |
| `records` | Ordered array of the record objects below |
| `next_cursor` | Resume string, or `null` at end |
| `routine_coalescing` | Object mapping each recipient session ID whose notification policy sets a nonzero routine interval to that interval in seconds; `{}` when none (see [routine coordinator wake windows](coordination-mailbox-v1.md#routine-coordinator-wake-windows)) |
| `notification_capabilities` | Array of advertised notification capabilities, currently `["routine-coalescing-v1", "notice-batch-v1"]`; see the batch notice submission section of [session notices](session-notices-v1.md) |
| `quota_rejections` | Bounded destination quota rejection events: sender, recipient, category, occurred_at, occurred_at_epoch, reason_code; no body or digest. Newest 32 per recipient / 256 globally, lazy 24-hour retention; independent of record pagination and healthy filtering. `null` when registry is unavailable; see [quota signals](coordination-mailbox-v1.md#quota-rejection-evidence-and-alerts) |
| `receipt_usage` | Idempotency receipt usage: `{count, limit, principal_count, compaction, principals}`, where `principals` lists at most 16 principals by descending count as `{principal, count, limit, evicted, last_evicted_at, compacted}`; `evicted` is a cumulative count of finished receipts evicted at the cap and `last_evicted_at` (UTC RFC3339, `null` when none) is its recency signal. `compacted` is the cumulative count of finished receipts compacted proactively, and `compaction` is the summary `{compacted, last_compacted_at}` over all principals (`last_compacted_at` is `null` when none). A principal's record persists while evictions or compactions recur less than one receipt TTL apart; once idle for a TTL it is removed lazily by a later eviction or compaction of any principal. `null` when the registry is unavailable |

| Record field | Type / meaning |
| --- | --- |
| `source` | `inbox` or `outbox`; terminal retained entries remain `outbox` |
| `message_id` | Stable message identifier |
| `sender` | Session address `{machine, session_id, session_incarnation}`; service address `{kind:"service", machine, service_id, service_generation}`; `null` for malformed historical sender metadata |
| `recipient` | Exact `{machine, session_id, session_incarnation}` |
| `category` | Sender category, default `uncategorized` |
| `sent_at`, `persisted_at`, `expires_at` | UTC timestamps or `null` |
| `unread_age_seconds` | Nonnegative integer since destination ingress, only for live unread mail |
| `end_to_end_latency_seconds` | Signed destination ingress minus source send time, or `null`; clock skew may make this negative |
| `mailbox_state`, `mailbox_revision` | `unread`, `read`, `acknowledged`, `expired`, `transferred`, `unknown` and revision; `null` for source-only records |
| `delivery_state` | `queued`, `delivered`, `rejected`, `delivery-unknown`, `unknown`; `null` for inbox records |
| `attempts`, `next_retry_at` | Source attempt count and queued retry time, or `null` |
| `last_attempt_at`, `state_changed_at` | Source attempt start / most recent delivery state transition time, or `null` |
| `reason_code` | Allowlisted federation reason or `unknown`, `null` when absent |
| `refusal_details` | Optional content-free quota metadata object described below; omitted when unavailable |
| `recipient_status` | `{runtime, broker, current_incarnation, heartbeat_at, heartbeat_fresh}` |
| `notification` | Exact-incarnation receipt described below, or `null` |
| `resume_carry` | Inbox mail moved by same-session resume: `{original_recipient_incarnation, from_incarnation, carry_count, carried_at, carried_at_epoch}` (UTC RFC3339 / Unix seconds); `null` otherwise and for outbox records |
| `reply_by` | Optional UTC RFC3339 reply deadline; absent when none (including outbox records) |
| `replied_at` | Present with `reply_by`: UTC RFC3339 accepted reply time, or `null` while unanswered |
| `anomalies` | Array of stable anomaly codes; empty for healthy records |

`refusal_details` is available only for source quota refusals. Its
optional fields are `quota` (quota name), `count` (the value admission would
reach), `limit`, `side` (evaluating side), and `host` (configured evaluating host).
`count` and `limit` are nonnegative JSON integers representable as `u64`; the
three text fields are strings bounded to 128 UTF-8 bytes each. Missing or invalid
fields are omitted, and the entire object is omitted if no supported field is
available. Inbox records and historical refusals without stored details omit it;
the audit never reconstructs missing details from current quota usage. Unknown
diagnostic fields, message bodies and upstream error text are never included.

`recipient_status.runtime` is `running`, `stopped`, `missing`, or `unknown`.
It uses existing exact runtime identity evidence; an absent local session
record is `missing`, but invalid/unavailable records are `unknown`.
`broker` is `ready`, `stopped`, `lost`, `starting`, or `unknown`; only a broker
matching the current session incarnation is used. `heartbeat_fresh` uses the
existing exact-incarnation heartbeat check and is `null` without that broker.
A stale heartbeat alone never establishes stopped/deleted state. Remote source
rows always carry unknown recipient status; collector failure or an offline
host cannot establish recipient deletion.

A `notification` is joined on recipient ID **and incarnation**, using the
newest `(generation, updated_at_epoch)` receipt when historical entries coexist.
It has `state`, `generation`, `notified_generation`, `queued_at`, `attempted_at`,
`updated_at`, `next_retry_at`, `reason_code`, and `reason_detail`. States are `queued`,
`attempting`, `prompt_submitted`, `attempt_unknown`, `undeliverable`, or
`unknown`. Notifications can coalesce multiple messages: the receipt is
recipient-generation evidence, not proof that one message was read/executed.
Notification timestamp zero/missing means `null`; the query never fabricates a
migration time or rewrites the stored receipt.

For a live unread message whose notification has remained queued for at least
300 seconds, `notification.delay` reports `state: delivery-delayed`, a safe
`reason`, the message's `age_seconds`, and a fixed `next_step`. Messages included
in the last successful notice do not get a delay diagnostic. It is `null` for
other messages. This diagnostic does not stop retries or establish that the
message was read.

`reason_detail` is `null` unless the last reason recorded one. It is a closed
set and carries no message or runtime content.

A guarded Claude text wake retains its route cause while queued,
submitted, or unknown: `notice-writers-disabled` (writers disabled in the daemon), `notice-provider-unsupported` (the launch could not use the
tested provider version), or `notice-receiver-not-attached` (the host rule disabled the module or no receiver was
installed for that launch), or `notice-runtime-unavailable` (native readiness
is unavailable). An unknown attempted generation is never resent.

When the guard observes a draft, the wake stays queued with
`reason_code: recipient-composer-not-empty`. The route cause stays in
`reason_detail`. After 300 seconds, `delay.next_step` asks the recipient to
send or clear the draft. The guard leaves the draft intact and the audit
omits its contents. An unreadable composer does not establish that a draft
exists and keeps its existing refusal reason.

For `recipient-coordination-not-quiescent` it names the blocking condition:
`active-claim` (the in-turn route only), `active-operation`,
`uncertain-operation`, `broker-not-authoritative`, `auth-quarantined`,
`restart-fenced`, or `resume-fenced` (Codex app-server is confirming a
terminal conversation switch).

For `provider-not-ready` it names the branch that deferred:

- `notice-writers-disabled`: the notice writer gate is disabled.
- `notice-runtime-unavailable`: the Claude module readiness observation is
  unavailable.
- `notice-module-binding-mismatch`: the Claude module could not prove the
  current managed launch and provider session binding. `rebind` repairs a
  conversation binding with a verified clear receipt. The notice module is
  mounted by managed launch or resume.
- `notice-baseline-missing` or `notice-baseline-unprovable`: the bound provider
  transcript is missing or could not be pinned safely. A never-used Codex
  thread can admit a first mailbox wake with a verified empty baseline.
- `notice-recipient-attached`: a tmux client is attached to the Claude
  recipient. Detach the client and leave Claude at an idle prompt for the next
  retry.
- `notice-attachment-unobservable`: the tmux attachment probe failed.
- `notice-coordination-unobservable`: the recipient's coordination state
  could not be read at the attempt fence. When a known broker or operation
  condition blocks admission, the reason is
  `recipient-coordination-not-quiescent` with that condition as the detail.
- `send-identity-mismatch` or `send-identity-unobservable`: the runtime or
  conversation identity could not be verified, including a different live
  Codex attachment.
- `send-composer-not-empty` or `send-composer-unobservable`: the first Codex
  wake could not verify an empty composer. The draft is preserved.
- `notice-idle-unsettled`, `send-idle-unobservable`,
  `send-session-not-idle`, `send-provider-event-pending`,
  `send-completion-evidence-missing`, or `send-guard-observation-timeout`:
  the Claude idle proof or its bounded observation was insufficient. Let any
  pending work or hook ingestion finish and check activity status if the
  refusal persists.
- `completion-evidence-stalled`: the Claude Stop still lacks completion or
  admissible provider idle evidence after the five-minute quiet window.
  Check activity status and the provider observation.
- `notice-not-prepared`: the wake notice could not be prepared for another
  reason.
- `prompt-control-unavailable`: no structured prompt control for the Codex
  runtime.
- `prompt-submission-refused`: the structured prompt submission was refused.
  A stable refusal code from a fixed list of known codes follows as
  `prompt-submission-refused:<code>`; any other code is reported as plain
  `prompt-submission-refused`.
- `notice-attempt-not-admitted` means the guarded notice send refused the
  attempt before writing. This includes a Codex wake claimed before a terminal
  resume and refused at the native write.
- `send-idle-unobservable:<native_idle_reason>`: a native idle observation
  refused the notice before an attempt. The suffix is one of the fixed
  [Send v1 native idle reasons](send-v1.md#observation-limits); unknown suffixes
  are discarded. It never includes a raw provider error or status value.
- `authorization-timeout`: the Claude native receiver did not authorize the
  notice before the deadline.

These Claude refusals occur before the mailbox generation is claimed. With
an authoritative broker, the recipient can read pending mail with
`agent-session message inbox --session SESSION_ID --format json` while
delivery is deferred.

## Classification and joining

| Code | Condition |
| --- | --- |
| `overdue-reply` | Retained destination mail has `reply_by` strictly before observation time and no accepted `reply_to` response; independent of `--older-than`, read/acknowledged/expired state |
| `overdue-unread` | Live unread destination mail has ingress age greater than threshold |
| `recipient-stopped` | Live unresolved inbox mail targets the current incarnation and its exact runtime or broker is stopped |
| `recipient-missing` | Live unresolved inbox mail targets a provably absent local session record |
| `incarnation-mismatch` | Live unresolved inbox mail targets a different incarnation from the current local record |
| `queued-overdue` | Source delivery remains queued longer than threshold since source submission |
| `rejected` | Source terminal admission failure |
| `delivery-unknown` | Source cannot confirm delivery (including an unrecognized delivery state) |
| `notification-failed` | Live unresolved inbox mail has exact-incarnation `attempt_unknown` or `undeliverable` notification, except the normal `hook-delivered` fallback |

Unresolved inbox mail means live `unread` or `read`; acknowledged, expired and
transferred mail does not raise recipient or notification anomalies. Reply deadlines remain separate
from those mailbox states; a retained acknowledged/expired message may still
have an unanswered reply obligation. Multiple flags coexist.
Expired-but-unpruned mail projects `expired` without altering stored state.
An accepted remote reply still clears its obligation if the registry marker
write was interrupted: audit joins durable acceptance metadata without
mutating either store. Normal source recovery persists the marker before
compaction can discard that metadata.

Collectors query `--include-healthy`, then join source/destination observations
by message ID **and both complete endpoint incarnations**. Keep source send,
destination ingress, delivery, mailbox and notification states separate.
`delivered` means destination persistence; it never overrides destination
`unread`. A stopped-target submission may remain queued/rejected at the source
without creating any destination mail. Accepted-then-stopped mail is a separate
inbox orphan. Local and destination federation quota rejections appear in the separate bounded
`quota_rejections` log, without fabricating an admitted inbox record. Other
synchronous local refusals have no destination audit record.

Records sort by a stable metadata key containing source, message ID and both
addresses. Cursors resume strictly after that key and bind the query filters.
Candidates are cursor-filtered and ordered before full record projection and
recipient probes; projection stops after one page plus a lookahead. Stateless
CLI pages still reread the bounded stores, so collectors should use limit 100
for larger scans. Cursors are body-free strings, treated as opaque by consumers, and are
URL-encoded for HTTP. Each page reads independent atomic file snapshots;
pages are **not a transaction** across changing inbox/journal/runtime state.
Concurrent insertion before the cursor or changing anomalies can require a
fresh scan. Consumers retain the observation interval and restart periodic
scans; they must not treat a partial/failed scan as a clean host.

## Retention and compatibility

Readers accept registry v1 and v3 through v7 and federation journal v2 through v7. A retired
registry v2 or journal v1 is reported as an unsupported source; the coordination commands refuse
it with `coordination-registry-retired-shape` or `federation-journal-retired-shape`, naming the
shape, and leave the file untouched.
Journal v5 retains quota refusal details; v6 retains destination suppression
receipts. Registry v3 fences older writers that would erase suppression decisions;
registry v4 is the fence written by the first worker delegation (see
[scoped worker delegation](scoped-worker-delegation-v1.md#private-audit)).
Registry v5 fences notification history and v6 fences routine coalescing (see
[routine coordinator wake windows](coordination-mailbox-v1.md#routine-coordinator-wake-windows)).
Registry v7 fences destination quota evidence and alert state.

A wake deferral from `clear --wait-idle` or `message defer-wake` has no registry fence. It
lives in `coordination/wake-deferrals.json`, written atomically under its own
lock and read without one, and `lock_registry` overlays it onto the in-memory
registry. The registry JSON keeps a best-effort mirror for hook binaries 1.46.4
and 1.46.5, never read back as truth. Serve and the target hooks must be
1.46.6 or later for full protection.

Missing stores are empty; corrupt/unreadable/unsupported stores produce `partial` with a fixed
source code, leaving the other source observable. Store reads retain existing
private-file checks. Federation journal reads are bounded to 38,535,168 bytes,
matching the delivery writer. Retention limits and delivery behavior are
unchanged: the audit only reports records still retained by their owners.

New source writers persist submission time through terminal compaction and
record each attempt start and actual state transition. New queued submissions
start their transition time at submission. Compaction preserves these times.
Expiry-only finalization records a state transition but no new relay attempt
time. The existing retry-accounting `attempts` count is preserved, including
its expiry-finalization increment; it is not proof of network contact.
Historical terminal entries lacking submission/attempt/transition timestamps
project `null`; expiry never serves as a substitute send time. A journal with
these timestamp fields writes at least v4 so older strict readers fail closed
rather than silently discarding metadata.

Stored refusal details select v5 and survive terminal compaction. Once a journal is v5, later writes keep at least v5 even if
no refusal details remain. Rollback after a v5 write requires a reader/writer
that understands v5 and the 38,535,168-byte bound; older versions fail closed.
There is no automatic downgrade, timestamp inference or reconstruction of
missing historical refusal details. See [Session coordination
v1](session-coordination-v1.md) for the journal admission reserve.

## Validation

The metadata fixture covers overdue unread, stopped/missing/old targets,
source pending/rejected deliveries, historical unknown times, notification joins,
healthy/acknowledged rows, pagination, and body/token/hash/path/reason canaries.
Unit tests cover threshold boundaries, unknown/unsupported sources, notification
uncertainty, cursor validation, mailbox-state filtering and cursor binding, and
terminal timestamp compaction. CLI and daemon
tests compare private store bytes before/after queries and exercise operator
access boundaries. The separate-root federation fixture exercises a submission
to a stopped fixture broker and accepted-then-stopped inbox mail without
fabricating an unread destination entry for rejected/pending submission.
