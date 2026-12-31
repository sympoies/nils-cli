# Coordination federation and service messages v1

Part of [Session Coordination V1](session-coordination-v1.md). Its scope and shared rules also apply here.

## Cross-host mailbox federation v1

Federation adds `message send --to-machine MACHINE`, `message peers --session ID`,
`message delivery --session ID --message ID`, and automatic remote `message reply`.
Delivery lookup checks the sender's federation outbox first, then resolves a
same-machine message from the local mailbox registry. Local results expose the
mailbox state, such as `unread`, `read`, or `acknowledged`.
`--host` continues to control attach-command generation. Omitted `--to-machine`
retains the local mailbox, and a `--to-machine` naming the sender's own machine
is delivered through the local mailbox without a federation journal entry.

With `--expect-label`, a different machine receives a
[conditional send](#conditional-send). A target naming the local machine
uses the [local label check](send-v1.md#workflow-label-precondition).

Recipients apply the [verification guidance](coordination-mailbox-v1.md#recipient-guidance)
to cooperating-peer messages. Notification, inbox persistence, read/acknowledgement
and accepting work are separate events.

The source CLI reads the private `coordination/daemon-endpoint.json` in its state root and authenticates
to its own daemon with the current session capability. It never reads relay or machine operator secrets.
The daemon discovers authorized recipients at `GET /api/coordination/peers/v1` (query `source_session_id`
and `source_incarnation`) and submits to `POST /api/coordination/relay/v1` at the configured edge. Only
Console-registered sessions with exact ownership and current coordination support are eligible. The edge
owns owner isolation: same-principal messaging is the default, and cross-owner messaging requires an
explicit edge-configured allowance.

Discovery and delivery must apply the same allowance, retain both current ownership/incarnation checks,
and constrain each endpoint to its own owner's permitted machines. A mailbox allowance grants no board
visibility, Console list, attach, or transcript access. The daemon never accepts a caller-supplied
allowance or bypasses discovery for a new send. The edge binds its outbound service bearer to the source
machine and chooses destinations from its configured machine inventory. Configure an allowance in the
owning relay implementation; no additional daemon setting is required.

### Local daemon request failures

When the session CLI cannot complete a mailbox request to its own daemon, it
returns `remote-messaging-unavailable` (exit 1). The additive
`error.details.reason` field identifies the step that failed.

| Reason | Meaning |
| --- | --- |
| `endpoint-missing` | The daemon endpoint file was absent. |
| `endpoint-unreadable` | The CLI could not read the file or it failed the private file checks. |
| `endpoint-invalid` | The endpoint JSON or loopback URL was invalid. |
| `client-build` | The CLI could not construct its HTTP client. |
| `request-timeout` | The request timed out before the response headers arrived. |
| `request-connect` | The CLI could not connect to the daemon. |
| `request-send` | The request failed for another reason before a response arrived. |
| `response-read` | The CLI could not read the complete response body. |
| `response-too-large` | The response body exceeded 1 MiB. |
| `response-invalid-json` | The body was not valid JSON. |
| `response-invalid-error` | An unsuccessful response lacked a usable error code. |

These values contain no request or response data and do not change retries or
stored delivery reasons. A valid daemon refusal keeps its own details and exit
status, even when its code is `remote-messaging-unavailable`.

### Stopped-source transfer

The proposed [domain handover](domain-handover-v1.md#federation-and-evidence)
requires separate authenticated relay routes for runtime evidence,
reconciliation and receipt-bound exceptions. An ordinary transfer envelope
cannot authorize coordinator operations or a return to a prior participant.

[`message transfer`](coordination-mailbox-v1.md#transfer-across-machines) uses
schema `agent-session.remote-transfer.v1`. It has the fields and limits of
`remote-message.v2`, always carries `forwarding`, names a session sender and has
no `expect_label`. The sender has no current coordination support, so the relay
accepts it only for a source that its machine reports as stopped, and answers
`transfer-source-not-stopped` otherwise. The receipt is the ordinary
`agent-session.remote-delivery.v1`.

The source daemon proves the source stopped, and the message still unread,
immediately before each POST. It records a refusal like a relay refusal, except
that nothing was sent and no attempt is counted, so a transfer that never
reached the relay ends `rejected`, not `delivery-unknown`. It retries when the
state cannot be proven. No discovery or recipient repair applies, and a failed
transfer admits no failure notice, which the stopped sender could not read.

A journal that holds a transfer uses `agent-session.federation-journal.v8`, so a
daemon without the source check refuses it.

### Wake status

On an explicit `message delivery` read of a delivered, unsuppressed remote
session message, the source daemon uses the authenticated outbox identity.
After releasing its locks it posts only `{message_id, from, to}` to
`POST /api/coordination/wake-status/v1` with its relay bearer. Both addresses
are complete triples of `machine`, `session_id` and `session_incarnation`.
The relay must bind the source machine, check current ownership and permission
to message the exact destination, and forward the same query to
`POST /coordination/messages/wake-status/v1` with the destination operator
bearer and `X-Agent-Session-Relay-Token`.

The destination checks both full addresses against the stored message.
An unknown ID, expired message or mismatched address produces the same
HTTP 401 `coordination-unauthorized` response. A successful response contains
`{message_id, from, to, wake: {state, reason, detail}}`. The caller checks
all three echoed fields before accepting the projection. No message body,
envelope, prompt, capability or audit history travels in this exchange.

| Wake state | Allowed reasons |
| --- | --- |
| `queued` | `notification-pending`, `recipient-working`, `provider-not-ready`, `recipient-coordination-not-quiescent` |
| `attempting` | `notification-attempting` |
| `attempt_unknown` | `agy-no-provider-work`, `agy-quota-exhausted`, `mailbox-drained`, `submission-outcome-unknown`, `notification-attempt-deadline-exceeded`, `recipient-runtime-unavailable` |
| `prompt_submitted` | `prompt-accepted` |
| `undeliverable` | `recipient-incarnation-replaced`, `coordination-disabled`, `provider-unsupported`, `notification-state-invalid` |
| `unavailable` | `wake-status-unsupported`, `wake-status-unavailable` |

`detail` is null or a fixed notification condition code. Both daemons apply
the [receipt detail allowlist](../../src/coordination/notification.rs).
The relay must discard unknown fields and unrecognized detail. An HTTP 404
whose body error code is `message-not-found` (the recipient session is gone)
maps to `wake-status-unavailable`. A missing route — an HTTP 404 with any
other error code, an unreadable body, or a body over the 8192-byte bound —
maps to `wake-status-unsupported`. A timeout (three seconds), unreachable
endpoint, unknown state or reason, invalid echo, or missing matching agy
evidence yields `wake-status-unavailable`. This includes recipients without
an agy projection. No relay error text reaches the sender; only these two
fixed reasons.

The CLI exposes this snapshot under `wake`. The outer `delivered` receipt
still proves persistence only. Lookup never resubmits mail, claims a generation,
marks a message read or initiates a prompt.

### Conditional send

`message send --to-machine MACHINE --to ID --expect-label KEY=VALUE` carries the
expectation to the receiving daemon, which compares it. The sender never reads
the remote label, so no unconditional entry can exist for a later delivery.

- The local daemon route accepts an optional `expect_label` object with `key`
  and `value` and rejects it on a reply, forwarded, or service-origin send.
  The relay envelope carries the same optional object. Both omit it when
  absent, so unconditional requests, digests, and envelopes are unchanged.
- A labeled envelope uses schema `agent-session.remote-message.v3`. Ingress
  requires that schema exactly when the object is present and rejects the
  object under any other schema. An older daemon rejects the unknown schema
  and field, and a strict relay rejects the schema, so an unsupporting
  receiver refuses with `remote-message-invalid` and never delivers
  unconditionally. Journals holding a labeled entry use
  `agent-session.federation-journal.v7`.
- The receiving daemon compares after its durable-replay and incarnation checks
  and before mailbox admission, under the recipient session lock held through
  the registry save. The label writer takes the same lock. The recipient must be
  addressed by its exact session ID. A missing or different value persists
  nothing and returns `send-label-mismatch` without echoing either value.
- The sender's outbox entry ends in terminal `rejected` with reason
  `send-label-mismatch`, even after earlier unconfirmed attempts, because a
  prior delivery would have replayed its receipt first. A mismatch is never
  retried, so a stale request cannot arrive later. A request that stays queued
  while the destination is unreachable is compared when it arrives.
- The expectation is part of the request digest. Reusing an idempotency key
  with the same label returns the original outcome, and with a different label
  returns `idempotency-key-conflict`. An unknown outcome is read with
  `message delivery`, which reports `delivered`, `rejected` with its reason, or
  `delivery-unknown`.
- Workflows rotate the former holder's label before publishing the new
  assignment, as for a local send. A request validated against an earlier
  generation is then refused by whichever session it addressed.

Upgrade receiving daemons before relying on federated preconditions. Sending
to an older daemon fails visibly as above.

### Owned provider lifecycle continuity

Running sessions in the daemon's `GET /sessions` snapshot may publish
`provider_continuity` under this contract:

```json
{
  "provider_continuity": {
    "schema_version": "agent-session.provider-continuity.v1",
    "provider": "claude",
    "links": [
      {
        "kind": "clear",
        "from_incarnation": "runtime-one",
        "to_incarnation": "runtime-one",
        "from_conversation": "conversation-one",
        "to_conversation": "conversation-two",
        "at_epoch": 1794700000
      }
    ]
  }
}
```

Only an owned `clear`, `restart`, or `resume` on the same managed session id
appends a link, as does a Claude `/clear` typed in the provider UI: a
`SessionStart` hook with `source` `clear` from the session's own live runtime,
which keeps the runtime identity and binds a new provider conversation, appends
the same `clear` link as `agent-session clear`. A Claude `/resume` typed in the
provider UI does too: its `SessionStart` hook has `source` `resume` and names
another conversation than the bound one. A `source` `resume` start that names
the bound conversation is a relaunch and adds no link.

A Codex switch in the TUI adds the same link:

- Through the app-server proxy, when the response to `thread/start` or
  `thread/resume` names another primary thread.
- In tmux mode, when a prompt hook from the managed pane names another thread.

Fresh records, provider imports, and adopted external conversations begin
without links. Any other native provider observation of a new conversation does
not mint continuity. A no-op resume adds nothing; a failed relaunch that
restores the previous record also restores its prior chain.

An explicit `rebind` to another conversation adds one `clear` link only when a
clear receipt of the session proves that the switch came from a managed clear:

- The receipt has `clear_submitted_at`, and its outcome is
  `clear-submission-unknown` or `timed-out`.
- Its `session_incarnation` is the current incarnation.
- Its `old_provider_session_id` is the conversation that the record is bound to,
  and the clear was submitted after the record was bound to it.

Without this proof, `rebind` changes the binding and adds no link.

`clear` means "same runtime, another conversation", from `/clear`, `/new`, or
`/resume`; `restart` and `resume` preserve the conversation while replacing the
runtime incarnation. Links persist in the session record, oldest first,
retaining at most the last 16.

A chain never enters one conversation twice, because the relay refuses that.
A switch to a conversation that is already in the chain drops every link up to
the last visit of that conversation, in the same write that adds the new link.
For example, A to B by `/clear` and back to A by `/resume` keeps only the link
from B to A. A relay that last read the chain in a dropped part can no longer
connect its grant, so several switches without a relay read in between can need
ownership recovery.

The session record keeps the conversations of the dropped links in
`provider_continuity_dropped`, at most the last 16. `archive import` and
`archive reconcile` use them, so the session still owns these conversations.
The snapshot does not contain this field.

Each link's `from_*` equals the previous link's `to_*`. The `at_epoch` value
is an integer from 0 through 9007199254740991 (JavaScript's
`Number.MAX_SAFE_INTEGER`) and never decreases, including when the clock moves
backward.

The last link matches `session_incarnation` and `provider_resume.session_id`.
Identifiers are nonblank, control-free strings of at most 256 bytes. The
provider matches the session and its resume metadata. The field contains only
identifiers already exposed to the relay, never prompts, transcripts, paths, or
account data.
Stopped/unknown sessions and malformed or endpoint-mismatched chains omit it.
An unproven transition breaks retained continuity; a later owned operation can
begin a new suffix but cannot bridge that gap.

If another live managed session is bound to the conversation that a `/resume`
opened, in Claude or Codex, no link is added and neither binding changes. The session view shows
the conflict as `conversation_switch`; see
[Serve observation v1](serve-observation-v1.md#health-and-session-projections).

This field supplies evidence, not authority. The relay consumes its configured
machine's authenticated snapshot, validates the chain back to an existing
grant, and advances that grant's incarnation and conversation in one
compare-and-set. The principal, machine, managed session id, and selectors
remain unchanged. Missing or invalid evidence preserves the relay's refusal
and ownership recovery behavior. See the
[relay contract](https://github.com/sympoies/salon/issues/529).
Automatic rediscovery and mailbox delivery after clear plus restart require
both daemon and relay releases; this daemon does not claim, transfer, or
rebind ownership.

The JSON envelope is `agent-session.remote-message.v1`:

```json
{
  "schema_version": "agent-session.remote-message.v1",
  "message_id": "a UUID",
  "from": {"machine": "host-a", "session_id": "source", "session_incarnation": "launch UUID"},
  "to": {"machine": "host-b", "session_id": "target", "session_incarnation": "launch UUID"},
  "body": "peer message text",
  "body_sha256": "lowercase SHA-256 hex",
  "created_at_epoch": 1800000000,
  "expires_at_epoch": 1800086400,
  "reply_to": null,
  "reply_depth": 0
}
```

Session-origin v1 and v2 envelopes may include optional `reply_by_epoch`, an
integer Unix timestamp from 1 to 604800 seconds after `created_at_epoch`, both
bounds inclusive. The relay preserves it unchanged; delivery never resets the
deadline. A missing field means no reply deadline. Relay consumers must accept
the field before a release sends deadlines through them; see the
[reply deadline contract](coordination-mailbox-v1.md#optional-reply-deadlines).

The destination `POST /coordination/messages/receive/v1` requires both the existing
operator bearer and a distinct `X-Agent-Session-Relay-Token`. It validates schema,
body digest, expiry, mailbox quotas, current recipient incarnation and ready
broker before atomically persisting inbox, origin, notification and dedup receipt.
It returns raw JSON `agent-session.remote-delivery.v1` with `message_id`,
`state: delivered`, `recipient` (the complete `to` address), and
`persisted_at_epoch`. `delivered` proves destination persistence only. Session
capabilities and bodies never appear in delivery status or diagnostic logs.

Peer discovery returns raw `agent-session.remote-peers.v1`, with `peers` containing
`machine`, `session_id`, `session_incarnation`, and `messaging_supported`.
The optional `messaging_unavailable_reason` string may be absent or null.
Recognized reasons are `daemon-unsupported`, `coordination-disabled`, and
`coordination-unavailable`; missing, null, or unrecognized reasons use the generic
unsupported observation without copying upstream text. `coordination-unavailable`
is transient rather than a definitive lack of messaging support.
`GET /sessions` advertises `data.coordination.remote_messaging_supported`;
per-session `coordination_mode` and `coordination.coordination_available` determine
current recipient readiness.

New submissions match the exact machine and session ID from authorized peer
discovery, preferring the first supported exact row when duplicate rows exist.
An absent exact address in a valid snapshot returns
`remote-recipient-not-discovered` with fixed guidance to check both address fields
using `message peers`. Absence may also reflect an omitted unavailable-host
snapshot and does not prove deletion or lack of capability. Failed or invalid
peer discovery retains `remote-messaging-unavailable`.

The optional `excluded` array is separate from authorized `peers`. Each entry
contains `machine`, `session_id`, and `reason`. `message peers --format json`
preserves these entries, including unknown reasons; text output labels them as
excluded with the reason. An endpoint without `excluded` keeps the existing
output and discovery behavior.

If no authorized exact peer exists, an exact excluded address returns
`remote-recipient-excluded` (CLI 65), with `machine`, `session_id`, and the
unchanged relay `reason` in error details. No envelope is enqueued. For
`ownership-binding-stale`, the message and structured `recovery` name the
owner-authorized relay operation `import-owner --claim-session --expected-incarnation`:
check first, then apply, fencing the current recipient incarnation. This is an
operator recovery step, never an automatic re-bind or a grant of authority.
The relay's [owner re-bind procedure](https://github.com/sympoies/salon/blob/main/docs/coordination-resume.md#re-bind-through-the-existing-owner-maintenance-command)
defines the scoped arguments and check/apply sequence.
Unknown reasons retain the typed exclusion without prescribing that recovery.

A discovered exact peer whose `messaging_supported` is not true returns
`remote-messaging-unsupported` for definitive or unknown unsupported reasons. An
explicit `coordination-unavailable` row receives one fresh discovery attempt bound
to the initially selected recipient incarnation. A persistent transient failure
returns `remote-messaging-unavailable`; no replacement incarnation is selected.
Neither refusal enqueues an envelope. Idempotent replay precedes discovery and
keeps the original recipient incarnation.

Source outbox submission returns a raw delivery projection (wrapped in the usual
CLI envelope for CLI callers): `message_id`, `state`, `sender`, `recipient`,
`attempts`, `reason`, and optional `receipt` and `refusal_details`.

The optional `refusal_details` object retains only quota refusal metadata: `quota`, `count`,
`limit`, `side` and `host`. Each field is optional; `count` and `limit` are
nonnegative JSON integers representable as `u64`, and each text field is bounded
to 128 UTF-8 bytes. Missing or invalid fields are omitted; if no supported field
is available, the object is omitted. Historical refusals without stored details
remain absent and are never reconstructed from current quotas. The object
survives terminal compaction and is also exposed by [Mail audit
v1](mail-audit-v1.md), including quota refusals conservatively classified as
`delivery-unknown`. Message bodies and upstream error text are excluded.

States are `queued`, `delivered`, `rejected`, or `delivery-unknown`. Network errors retry five seconds
after the request finishes until expiry. Due entries are selected by their retry deadline, so a
repeatedly timed-out entry cannot starve later messages. A retryable transport failure
(`remote-messaging-unavailable`, `coordination-unavailable`, including an unsupported refusal explicitly
classified as coordination unavailable) also defers every other already-attempted queued envelope for the
same destination address (machine, session and incarnation) to the same retry deadline.

A `session-incarnation-conflict` refusal during outbox delivery on the first attempt of an ordinary
session send triggers a single repair attempt. The destination checks the incarnation
before persisting, so the refused envelope was never admitted. The sender re-resolves the recipient
through discovery and, when the same session id now answers with a different incarnation, persists
that incarnation on the queued envelope and retries the relay once under the same message id and
idempotency key. The retry keeps the exact session id, so destination fencing by session id is
unchanged. Service sends and forwards reject the conflict without retrying. A forward keeps the
recipient incarnation recorded in its last hop. A reply keeps the historical origin address recorded
on its parent message. A conflict after any prior unconfirmed attempt keeps the conservative
classification below.

An unavailable session or offline machine then costs one probe per destination session per retry interval
and cannot delay due envelopes for other destinations. A fresh envelope still gets its own first attempt.
The worker wakes on enqueue or the next pending deadline, and at least every 30 seconds, because a
transfer is queued by another process. No registry, journal or session lock spans network I/O. A source
restart preserves the journal's envelope and recipient incarnation, including an incarnation persisted
by the conflict repair. Retries with the same idempotency key and content return the original identity
without rediscovery; changed content is rejected.

Only queued (undelivered) envelopes carry bodies and count against the pending caps: 512 per destination
machine and 2048 in total. Once an entry is terminal (`delivered`, `rejected` or `delivery-unknown`)
every journal write compacts it into a body-free retained record (message ID, sender, recipient,
idempotency key, request digest, state, attempts, reason, expiry, and the receipt's `persisted_at_epoch`,
from which the accepted receipt is rebuilt). Replay, reply replay and delivery status read queued and
retained entries alike. Queued plus retained identities are bounded to 16384.

Journal admission reserves 5,242,880 bytes: the existing 262,144-byte bookkeeping reserve plus 4,980,736
bytes for bounded refusal diagnostics across all 2048 queued envelopes. The hard journal cap grows by
that same 4,980,736 bytes to 38,535,168 bytes, leaving the enqueue byte budget unchanged at 33,292,288
bytes. A submit whose encoded journal would exceed that enqueue budget is refused. Each bound refuses at
capacity and never evicts a live identity; identities are retained until 24 hours after expiry. Expiry
without a confirmed receipt remains unknown, including the case where the receiver saved the message but
its response was lost.

An admission rejection on the first attempt is `rejected`; after any prior unconfirmed attempt it is
conservatively `delivery-unknown`, retaining the last reason. In particular, replacement after a lost
response cannot prove nondelivery.

Terminal session-origin failures are reconciled into one local sender-mailbox
notice from the daemon's `agent-session-delivery` service origin. Its bounded
body contains the original message ID, a fixed reason code, delivery inspection
and retry guidance; it contains no original body, credential, or upstream error
text. The original sender incarnation remains the recipient: replacement never
retargets the notice. Existing mailbox admission and notifications apply. A
stable notice ID and retained ingress receipt prevent duplication after restart
or acknowledgement; unavailable notice persistence is retried without changing
the original terminal delivery state or replaying its remote envelope.

Destination delivery receipts have a retention deadline 24 hours after
envelope expiry. When the receive principal reaches its receipt budget, the
oldest receipts of finished deliveries can be evicted first. Ordinary mail can
still be admitted when no receipt slot is available. An exact retained receipt
replays before expiry, current recipient incarnation, or mailbox checks.
Same-ID changed-content retries conflict. For new deliveries, the destination
checks expiry again under the final registry lock. Remote replies preserve the
original sender incarnation and the existing revision and maximum-depth (16)
checks.

### Destination exclusion

`POST /coordination/messages/exclude/v1` requires the operator bearer and the
dedicated `X-Agent-Session-Relay-Token` header used by receive ingress. The
authenticated relay owns verification of source identity and ownership before
forwarding. The receiver accepts exactly these request fields.

| Field | Value |
| --- | --- |
| `schema_version` | `agent-session.remote-exclusion.v1` |
| `message_id` | Original message UUID |
| `from`, `to` | Original address tuples, each with `machine`, `session_id`, and `session_incarnation` |
| `envelope_sha256` | 64 lowercase hexadecimal characters for the SHA-256 of the receiver's compact serialization of the original envelope |
| `created_at_epoch`, `expires_at_epoch` | Original integer Unix timestamps |

HTTP 200 returns raw JSON with schema `agent-session.remote-exclusion-receipt.v1`,
the six original binding fields, and the following outcome fields.

| `state` | `reason` | `persisted_at_epoch` | `retain_until_epoch` |
| --- | --- | --- | --- |
| `excluded` | `recipient-retired` or `recipient-unknown` | Exclusion commit time | Original expiry plus 24 hours |
| `delivered` | `already-delivered` | Original delivery commit time | `null` |

A retired recipient has the exact saved incarnation and verified stopped
state. An unknown recipient has no record for that session ID. The receiver
locks the recipient record and then the registry. An earlier admission returns
its delivered evidence. An earlier exclusion blocks subsequent admission of
the original message UUID, including changed content or recipient recreation.
Retained exact outcomes replay before the expiry and recipient checks.

A refusal returns `ok: false` and an `error` object with `code`, `message`,
and `details`. It creates no exclusion.

| HTTP | `error.code`                                  | `details.reason`        | Condition                                               |
| ---- | --------------------------------------------- | ----------------------- | ------------------------------------------------------- |
| 409  | `remote-exclusion-ineligible`                 | `coverage-gap`          | Incomplete delivery evidence for the request period     |
| 409  | `remote-exclusion-ineligible`                 | `evidence-storage-full` | No room to save an exclusion                            |
| 409  | `remote-exclusion-ineligible`                 | `expired`               | The envelope expired and no matching result is retained |
| 409  | `remote-exclusion-ineligible`                 | `recipient-active`      | The original incarnation is not proven stopped          |
| 409  | `remote-exclusion-ineligible`                 | `recipient-restarted`   | The exact session ID has a different incarnation        |
| 409  | `idempotency-key-conflict`                    |                         | The message UUID is bound to a different request        |
| 400  | `invalid-json-body`                           |                         | The body is malformed or contains an unknown field      |
| 422  | `remote-message-invalid`                      |                         | A parsed field value is invalid                         |
| 401  | `unauthorized` or `coordination-unauthorized` |                         | Operator bearer or ingress token refused                |
| 503  | `remote-messaging-unavailable`                |                         | The receiver cannot read or save authoritative state    |

The receiver saves a coverage gap in the registry transaction that loses
delivery evidence, including when capacity prevents keeping the receipt for
new mail. Gaps survive restart and compaction. A gap remains effective through
the latest retention deadline of the evidence it covers. Existing registries
have incomplete coverage for envelopes from before the upgrade. Exclusions
are body-free, share the receive principal's receipt budget, and are retained
through the deadline even under capacity pressure. The registry uses
`agent-session.coordination-registry.v8` after it records an exclusion or
loses delivery evidence, so an older writer cannot discard the fence.

Source envelopes live in the private
`coordination/federation-journal.json`, with supported schemas `agent-session.federation-journal.v2`
through v8. The v2 schema adds `retained` alongside `remote_outbox`, v3 retains category/forwarding
metadata, v4 retains audit timestamps, and v5 retains quota refusal details as described in [Mail audit
v1](mail-audit-v1.md). The v6 schema retains destination suppression receipts, and v7 retains the send label
precondition carried in the relay envelope, and v8 marks a journal that has held a stopped-source transfer.

Reads and writes are bounded to 38,535,168 bytes, 2048 queued envelopes and 16384 identities, with the
admission reserve described above. A retired v1 journal is refused with
`federation-journal-retired-shape`, naming the shape; the file is left untouched and is never read,
skipped or rewritten. Stored refusal details select v5; once v5 is stored, subsequent writes keep at least v5 even
if those details are no longer present. Rollback requires a reader/writer that understands the stored
version and byte bound; releases that do not know v5 fail closed without discarding its metadata. There
is no automatic downgrade or reconstruction of missing historical details. Stored suppression receipts
select v6 and later writes keep v6, even after those receipts expire.

Rollback after that write requires a reader/writer that understands v6; a prior strict reader refuses the
successor schema rather than reading the new retained shape under an old version. A dedicated private
`coordination/federation-journal.lock` serializes journal reads/writes with the same bounded,
owner-checked file locking rules as the registry. Authorization uses session then registry then journal
lock order. Federation delivery and retry operations read the journal first; an
unmatched delivery ID is checked against the local mailbox registry so accepted
same-machine messages remain inspectable.

A delivery lookup and a same-key `message send` replay
authenticate from the committed registry snapshot without taking the registry lock (a refused
snapshot reruns the locking authentication), so a queued remote message stays answerable while the
registry is contended. Only a first submit, a reply and the same-machine fallback take the registry
lock; their bounded `coordination-lock-timeout` adds `error.details.retryable`, `next_action`
(`retry-same-idempotency-key` or `retry-delivery-check`) and `recovery.kind` `mailbox-contention`.
Such a timeout means the state is unknown, not failed: rerun the same request, or `message delivery`
with the id from the first send response.

The journal is saved atomically and no lock spans HTTP. Unsupported or corrupt journal versions fail closed without
rewriting state.

Remote and local ingress share the existing mailbox admission rules, including
30 messages per pair per minute, a burst of 10 per second, the recipient mailbox
limits and the 68 MiB global body quota. Refusal returns typed `rate-limited` or
`quota-exceeded` before inbox persistence.

Every `quota-exceeded` error carries content-free `details`: `quota` (for example
`federation-pending-destination`, `federation-pending`, `federation-retained-ids`,
`federation-journal-bytes`, `recipient-messages`, `recipient-bytes`, `registry-message-bytes`,
`registry-bytes`, `cursors`, `recipient-cursors`, `receipts`, `principal-receipts`,
`principal-receipt-bytes`, `completion-events`, `claim-fence-files`, `claim-fence-operation-files`,
`provider-turn-receipts`), the current `count`, the `limit`, the evaluating `host`, and `side`: `source`
for the sending host's federation outbox, `destination` for remote admission, otherwise `local`.

`count` is the value that admitting the request would reach. Source federation refusals add
`destination_machine`, `pending`, `pending_to_destination`, `delivered` and `retained`. The message ends
with `(<quota> <count>/<limit>)`. The CLI reports its local daemon's refusals with that daemon's own
code, message and details; only refusals that came back through the relay are described as "remote
mailbox request was rejected", keeping just these quota fields from the relayed details.

Recipient quota warnings are derived without changing message retention or
admission. `message inbox` adds nullable `mailbox_quota_warning`, independent
of the page/state filter; public list/glance metadata exposes the same warning
when present. At 80 percent of either the 256-message or 4 MiB recipient limit,
`status` is `near-limit`; at either limit it is `at-limit`. The warning includes
`message_count`, `message_limit`, `byte_count`, `byte_limit`, and `recovery`.
Counts use the existing admission predicate across the recipient's messages:
acknowledged, expired and deleted messages remain excluded. Warning projection
does not delete or acknowledge evidence.

For `recipient-messages` and `recipient-bytes`, `quota-exceeded` additionally
names the read/ACK recovery in its message and includes the same fixed
`recovery` object (`actor: recipient`, `action: read_and_ack`, `inbox_unread`,
`inbox_read`, `show`, `ack`, `guidance`). Relay receivers derive this instruction
locally from the allowlisted quota name; they never copy remote recovery text
or body data. Other quota axes retain their existing diagnostics.

The authenticated recipient lists unread/read mail with `message inbox`, uses
`message show` to read it, and ACKs handled messages with `message ack` using
the returned revision and a unique idempotency key. Show can advance revision;
ACK must use the latest one. Reading alone does not release quota. Operators
and senders ask the recipient to do this; they cannot ACK another recipient's
mail. Keep unread and archived evidence. The guidance does not promise that
ACKing current-incarnation mail resolves every historical-incarnation quota.

Destination inbox, notification, and the delivery receipt or coverage gap
share one registry commit. Authoritative sender identity is the existing
`sender_session_id` string: `remote:` followed by a canonical JSON tuple of
machine and session ID. Colon is forbidden by the local session ID validator, so
this representation cannot collide with a local session or controller. The
existing `sender_incarnation` retains the foreign incarnation. New projections
and replies decode the tuple; older writers preserve these existing fields and
cannot reply to it as a local session. No remote origin is normalized into a
local sender. Malformed reserved identities never route locally.

Receive receipts use the existing receipt schema and quota, with reserved
principal `remote:receive`, incarnation `v1`, operation
`remote-message-receive`, and the globally unique message UUID as key.
Exclusion records use `remote-message-exclude` with the same principal,
incarnation, and message UUID. The receive receipt digest covers the full
envelope. Same-ID local-message collisions also reject before mutation.

Rollback disables federation values and retains the journal and registry.
Keep registry writers on a release that supports v8 once exclusion or gap
state has been persisted. Pending remote delivery pauses until a
federation-capable daemon resumes. Existing sessions and pinned broker and
hook helpers do not require recreation.

## Service-origin submission

`message service-send --service ID --service-generation GENERATION
--credential-file FILE --to ID --body-file FILE --idempotency-key KEY
[--to-machine MACHINE] [--expires-in DURATION]
[--expected-recipient-incarnation INCARNATION]` submits through the owning
supervised daemon, without managed-session authentication. Its CLI envelope is
`cli.agent-session.message-service-send.v1`. Admission/configuration/revocation
are separate operator controls, described in the
[daemon runbook](../runbooks/serve-daemon.md#admit-a-local-mailbox-service).

`POST /coordination/services/messages/v1` accepts a direct loopback peer only,
with its distinct admitted service token in `Authorization: Bearer`. Unknown
fields and proxied requests are rejected. The JSON request is:

```json
{
  "service_id": "reporter",
  "service_generation": "generation-1",
  "to_machine": null,
  "to_session": "recipient",
  "body": "service-authored private text",
  "idempotency_key": "operation-1",
  "expires_in": "24h",
  "expected_recipient_incarnation": null
}
```

The daemon derives the source machine from its own configuration, authenticates
service ID/generation and credential possession, and requires `mailbox` scope
before local or remote submission, receipt replay and persistence. A downgrade
during discovery blocks outbox insertion. Committed outbox entries keep
their existing lifecycle. The relay's independent service-board grant
requires no messaging grant.

Neither a body-file CLI selector nor a session capability grants service
authority. Operator/federation tokens cannot authenticate this route. Existing
managed-session send authentication and wire serialization are unchanged.
An optional expected recipient incarnation rejects stale selectors; all
submissions require a full session ID and bind the exact live ready recipient
before commit. Receipts replay before fresh discovery, preserving the original
destination across movement.
Local and remote keys cannot silently cross routing channels.

Local mailbox responses retain `agent-session.message.v1`, with the sender
projection `{kind: "service", machine, service_id, service_generation,
authenticated: true}` and no session ID/incarnation fields. Recipient show/wait
bodies are `service_message`. Internal sender storage uses `service:`
plus the canonical JSON tuple `[machine, service_id]`, with generation stored
in the existing sender-generation field. This opaque principal is never loaded
as a session or adopted as controller guidance. The existing mailbox lock,
quota admission, notification scheduler and receipt store own local persistence;
there is no separate service queue.

The [service recipient contract](coordination-mailbox-v1.md#service-recipients)
defines replies to an authenticated service origin on the same machine.
The outbound service-origin transport below addresses sessions. Relaying a
reply to a service requires a separate route that preserves the exact service
destination and rechecks its admission at ingress. The local slice refuses
remote service reply destinations without creating outbox entries.

Remote submission uses the existing private federation journal and transport.
Discovery at `GET /api/coordination/peers/v1` supplies `source_service_id` and
`source_service_generation` instead of session selectors. The relay must bind
those selectors to the authenticated machine and its explicit service admission
before returning authorized recipients or forwarding an envelope. The distinct
wire schema is `agent-session.remote-service-message.v1`:

```json
{
  "schema_version": "agent-session.remote-service-message.v1",
  "message_id": "a UUID",
  "from": {
    "machine": "source-machine",
    "service_id": "reporter",
    "service_generation": "generation-1"
  },
  "to": {
    "machine": "destination-machine",
    "session_id": "recipient",
    "session_incarnation": "launch UUID"
  },
  "body": "service-authored private text",
  "body_sha256": "lowercase SHA-256 hex",
  "created_at_epoch": 1800000000,
  "expires_at_epoch": 1800086400,
  "reply_to": null,
  "reply_depth": 0
}
```

Both origin shapes reject unknown fields. The envelope schema discriminates
session from service origin; hybrid identities, schema/origin mismatches,
service reply parents and nonzero reply depth are invalid. Service tokens never
cross the machine boundary. Destination ingress still requires the existing
operator bearer plus distinct relay ingress token; that trusted relay attests
to the admitted source tuple. A caller's unauthenticated source strings never
replace those credentials. Destination body/digest/expiry/recipient/quota checks
and atomic mailbox/dedup persistence use the existing receive transaction.

Delivery projections remain `agent-session.remote-delivery.v1`, with a service sender including `kind:
"service"`; delivery receipts remain unchanged. Network errors retain queued envelopes and retry through
the existing drain. Rejected or uncertain service deliveries retain their original envelopes inside the
same bounded journal until message expiry, allowing safe operator reconciliation without retargeting or
losing live queued content. The existing drain deadline wakes for that expiry even without another
submission; bodies then compact to the existing body-free identity retention. These held failed envelopes
consume the existing outbox count and byte budgets.

Delivered service records and managed-session terminal records compact as before. An uncertain prior
attempt remains `delivery-unknown` if a later rejection cannot prove nondelivery. Revocation blocks
further source submission/replay but preserves already committed deliveries. Rollback retains the private
journal: older daemons may refuse a service-bearing journal, so pause remote submissions and restore a
compatible owner rather than rewriting or deleting pending data. Local managed mailbox operations
continue to use their existing registry independently.

Service diagnostics contain fixed messages/codes and typed `retryable`,
`next_action` and bounded `recovery` fields. Body text, credential values, IO
paths and arbitrary peer error details are excluded. Typical codes are
`mailbox-service-unauthorized`, `mailbox-service-forbidden`,
`mailbox-service-request-invalid`, `mailbox-service-unavailable`, the existing
mailbox body/expiry/quota/rate/idempotency codes, and
`session-incarnation-conflict`. HTTP uses 401 for service authentication denial,
403 for nonlocal/proxied submission or an authenticated `board-read-only`
generation (`mailbox-service-scope-denied`, CLI exit 65, `retryable: false`,
`next_action: request_service_admission`, operator recovery), 409 for recipient/idempotency revision
conflicts, 400/422 for invalid requests, and 503 for unavailable coordination or
transport. The CLI uses usage/data/unavailable exit categories (64/65/69).

An absent remote address in a valid discovery snapshot returns
`remote-recipient-not-discovered` (HTTP 422 / CLI 65) with the fixed address-check
guidance, `retryable: false`, `next_action: inspect_submission_contract`, and
operator recovery. Inspect discovery and correct the address before a new
submission. Failed discovery and unavailable transport remain retryable with
`retry_same_submission` and `same_idempotency_key` recovery. A service submission
that times out waiting for a coordination store lock returns
`coordination-unavailable` (HTTP 503 / CLI 69) with the same retry action and
recovery.

Service route setup refusals instead return HTTP 503 / CLI 69 with
`retryable: false` and operator recovery. `mailbox-service-route-missing` names
the owning daemon's required `AGENT_SESSION_RELAY_URL`,
`AGENT_SESSION_RELAY_TOKEN` and `AGENT_SESSION_RELAY_INGRESS_TOKEN`, with
`next_action: configure_daemon_federation`. A service discovery HTTP 400 becomes
`mailbox-service-relay-unsupported` with
`next_action: configure_relay_service_route`; HTTP 403 becomes
`mailbox-service-relay-forbidden` with
`next_action: configure_relay_service_admission`. These fixed errors identify
the configured relay and required service-origin protocol/admission without
copying its response body or claiming which admission rule refused a 403.

For each `mailbox-service-relay-forbidden` or fallback
`mailbox-service-unavailable` submission, the owning daemon emits a warning on
stderr by default. It records the returned code, next action, a SHA-256
fingerprint of the service ID and generation, and a fixed cause code.
An unrecognized cause is labeled `unclassified`. Warnings omit request bodies,
credentials, raw identifiers, paths, and error messages and details. The
fallback remains nonretryable with `inspect_submission_contract` and operator
recovery.

Other discovery failures keep the retry behavior above. See the
[operator setup actions](../runbooks/serve-daemon.md#remote-service-activation-prerequisite).

## Message categories and recipient forwarding

Categories are sender-declared routing metadata: `uncategorized`, `progress`,
`handoff`, `blocker`, `decision`, and `report`. They confer no work authority.
`message send`, `reply`, and `service-send` accept `--category`; omission
projects as `uncategorized`. Replies declare their own category. Stored v1
messages add optional `category` and `forwarding` fields with defaults; existing
message and inbox projections keep their schema names and add the effective
category plus optional provenance. Inbox remains body-free. The local HTTP
send/reply bodies accept optional `category`; inbox HTTP queries accept one
`category`. The CLI's repeatable categories are an OR filter, composed with
`--state`, applied before pagination and normalized into the opaque cursor.
Changing the filter while reusing a cursor returns `cursor-invalid`.

```sh
agent-session message send --from "$AGENT_SESSION_ID" --to <recipient> \
  --category progress --body-file progress.txt --idempotency-key progress-001
agent-session message inbox --session "$AGENT_SESSION_ID" --state unread \
  --category progress --category handoff --format json
agent-session message forward --session "$AGENT_SESSION_ID" --message <message-id> \
  --if-revision 1 --to <destination> --to-machine <configured-machine> \
  --category progress --category handoff --idempotency-key route-source-rule-001
```

Forward selects one exact received message. Its repeated `--category` flags are
an optional source guard; it cannot change the category. The current recipient's
capability and incarnation authorize the operation. The implementation verifies
the source revision, category, body and expiry under the final commit lock,
creates a fresh destination message with identical body/category and capped
expiry, persists an idempotent source receipt (local) or durable outbox identity
(remote), and schedules the destination's usual body-free reminder. It never
reads, acknowledges or advances the source revision. Expired/quarantined sources
cannot be forwarded. `message-category-conflict`, `message-revision-conflict`,
`message-forward-loop`, `message-forward-depth-exceeded` and
`message-forward-invalid` are content-free errors.

The immediate `sender` remains the authenticated forwarder. Optional `forwarding` provenance is
explicitly attested by the forwarder, with `attestation: "forwarder"`, root `original_message_id`,
`original_sender` (session address or service origin), `original_recipient`, original creation and expiry
epochs, body SHA-256, and `hops`. Each hop records `source_message_id`, `source_revision`, `forwarder`,
`recipient` and `forwarded_at_epoch`. Original identity is provenance, not fresh end-to-end sender
authentication. Recipients apply the [verification guidance](coordination-mailbox-v1.md#recipient-guidance)
to forwarded content; a forwarded service body stays `service_message`.

Remote ingress retains the authenticated envelope creation epoch separately from local inbox
creation/ingress timestamps; a new forwarding root uses that source epoch. Existing stored remote
messages without this optional clock retain their previously stored creation value. Replies target the
immediate forwarder. Controller resume's existing `forwarded_from_incarnation`/`forwarded_at_epoch`
fields remain separate.

Forwarding rejects a destination matching the root sender/recipient or a prior hop participant by
machine/session identity, including a replaced incarnation. Eight hops are the maximum. Supported local
controller-authorized guidance carry records optional `recipient_transfers` on the existing hop, leaving
the historical recipient unchanged. Each event retains the received copy's UUID, exact `from`/`to`
addresses, controller address, source revision and transfer epoch. It changes only the incarnation of the
same machine/session.

The controller must equal that hop's forwarder, or the transfer's own `from` address for a same-session
resume carry, and share the recipient machine; creation occurs under the existing broker check and
controller authorization guard. Eight total transfers are allowed across all hops. Omitted or empty
arrays mean no transfers; null and unknown event fields are rejected.

Transfers continue exact hop identity and nondecreasing timestamps. Repeated transfers bind the same copy
and strictly increasing revisions; the next hop binds that copy UUID, a newer revision and the exact
transferred incarnation. The old carry metadata alone cannot authorize a transition. Transfers are
historical forwarder-attested data and confer no new authority. Incoming transport requires an empty
final-hop transfer array, preserving exact immediate sender/destination binding; only the local receiver
can add an authorized carry before its next forwarding operation. Ingress checks chain continuity, origin
kind, destination, body digest, expiry and bounds.

Identical operation retries replay before looking up the source or discovering the destination; changed
source/revision/destination/category-guard inputs conflict. A durable source receipt and destination
provenance provide the audit trail. Remote terminal compaction retains category/provenance without
retaining the body.

The recipient acknowledges its original independently from the destination's
copy. A routing application should save its compact digest and confirm remote
`delivery.state == "delivered"` before acknowledging the original. `queued`,
`rejected` or `delivery-unknown` is insufficient. A delivery receipt means saved,
never read or accepted; an acknowledgement means mailbox handling, never work
acceptance. Applications own category-to-destination configuration, stable
per-source/per-rule replay keys, retry/status polling, compact digests and
acknowledgement ordering. Rules should exclude forwarded messages by default.
A missing destination or failed/unknown delivery leaves the source available.

### Mixed-version rollout

Untagged remote requests/envelopes omit the new fields and preserve v1 wire
shape and replay digests. Tagged/forwarded session transport uses
`agent-session.remote-message.v2`; tagged service transport uses
`agent-session.remote-service-message.v2`. Upgraded ingress accepts exact v1
without extensions and v2 with category/provenance; it rejects version/field
mismatches. Existing authenticated submission/relay/ingress routes are retained.
Extended outbox records use `agent-session.federation-journal.v3`, retaining
body-free category/provenance data. New source timestamp metadata uses journal
v4; existing v2/v3 remain readable, and a v1 journal is refused with
`federation-journal-retired-shape`. See [Mail audit v1](mail-audit-v1.md)
for read-only owner projections and timestamp compatibility.

Old tolerant projection readers can still read additive JSON; old stored
messages project as uncategorized. Old strict remote endpoints or validating
relays reject v2 visibly; no downgrade strips category/provenance. Upgrade
source and destination daemons and schema-validating relays before enabling
routing. Do not let an older registry writer rewrite new metadata: an older
binary does not preserve fields it does not know. Untagged v1 operation remains
available during rollout. Release and routing activation belong to the
coordinator application owner.

The headless HTTP fixture accepts `--previous-policy-agent-session-bin <path>`
for a federation-aware build from before recipient notification policy. It
checks that the old registry writer and daemon journal reader refuse the
successor formats without rewriting bytes, then verifies new readers preserve
suppression. The separate `--previous-agent-session-bin` option retains the
older non-federated facade compatibility checks.
