# Domain handover v1

This is the implementation contract for [#5638](https://github.com/sympoies/nils-cli/issues/5638).
Managed access is disabled. The commands below require implementation
and security review. Ordinary commands keep their permissions. No
handover request can start, stop, resume or delete a session, move a
provider conversation, read a mailbox or change the caller's permissions.

One handover binds a predecessor P and a distinct successor S. Both must
have `role` equal to `domain-coordinator`. Each owning daemon reads the
current role under the session lock on every open request, including
preview and replay. Fence role writes and recheck the role and display revision
before deciding each effect. Use [deletion proof](#proof-of-deletion)
for a deleted P and the [journal](#replay-after-close) after close.
A role grants no caller authority. The current coordinator C uses its own
capability. P, S and C may share a machine or run on two or three machines.
A child can remain on any participating machine.

## Exclusions

Returning mail and children from a failed source that cannot launch again
is a known gap. It needs a separate security-reviewed design. The operator
can [reactivate P](../runbooks/session-lifecycle.md#reactivate-the-predecessor-without-rollback)
only after proving the failed attempt settled. If required native launch
evidence is irrecoverably lost, the step stays pending, both sessions
stay fenced and even manual reactivation is unavailable.

## Current coordinator

The configured relay is the only authority, even when all sessions
share a host. A daemon never consults a local designation. Without a
configured relay, refuse managed previews and writes before binding with
`handover-evidence-unavailable` and empty details. Create no state.
An outage, restart or configuration removal leaves existing fences in
place. Quiesce requests and move the complete durable records before
changing the authority.

The host operator installs `current-coordinator.json` on the authority host
in `/etc/agent-session` (physical `/private/etc/agent-session` on macOS).
Use the [lifecycle policy path checks](../runbooks/session-lifecycle.md#prepare-each-host)
with only the system location and root ownership throughout. Require a
regular file of at most 4096 bytes, no symlink component and no group or
other write access on the file or ancestors. Read through the verified
descriptor. No home, environment, state directory or HTTP override exists.

The file is one UTF-8 JSON object with exactly `schema_version` equal to
`agent-session.current-coordinator.v1` and `coordinator` equal to an Identity
as defined below. Only the operator or its privileged configuration service
writes it. Verify the intended live runtime on its owning daemon, write and
sync a fresh file in the same directory, atomically rename over the target
and sync the directory. Unlink and sync to revoke.

The authority's service user must be able to traverse the directory and
read each replacement. A root-owned file with mode `0644` works for a
non-root reader. In a container mount the protected directory read-only
at the system location. A single-file bind mount can pin the old inode
after rename or unlink and is forbidden. Reopen the path for every check.
Verify replacement and revocation from inside the running service before
activation. Keep all ownership and path checks on a read-only root.

A resume changes the incarnation. The old capability stays invalid.
The resumed session needs both a new capability and explicit replacement
of the designation.

The origin daemon verifies the ordinary session capability against the exact
current runtime and a fresh ready broker. The authority rereads the file and
compares all four fields with that authenticated identity on every request,
including preview, retry, receipt disclosure and each queued attempt. Repeat
before authorizing each effect. Replacement or removal applies on the next
check. A role, `attested_role`, title, ancestry, environment value, worker
delegation, host bearer or earlier receipt cannot substitute for either proof.

This reuses the operator policy trust model independently of lifecycle
enforcement. The lifecycle operator acts for machine requests and its time
is in seconds. Substituting it would lose the caller and creation precision.
The [succession grant](console-succession-stop-v1.md#delegation-and-receiver-proof)
delegates one acknowledged stop to its successor. It neither identifies
the current coordinator nor authorizes mail or lineage. Reuse its authenticated
transport boundary only. The handover routes neither depend on nor
replace the stop grant, its issuer or its activation. They work with
succession stop disabled.

### Rejected alternatives

- An operator service running the unchanged commands loses C as the
  lifecycle actor. It also cannot verify a remote parent before the decision or
  reverse delivered mail through the existing loop check.
- Direct peer authorization would require a second system for machine
  trust, owner checks and revocation alongside the existing relay.

Scoped daemon handlers call the native transfer and parent writers with
the verified coordinator principal. They never strip the managed caller's
identity or launch an operator shell.

## Client contract

Run on C's host. The following are the two complete managed forms. The first
transfer previews unless given `--apply`. All selectors shown outside
brackets are required, including local machine names.

```text
agent-session message transfer --handover-id H --request-id K \
  --from A --from-machine AM --from-created-at AT --from-incarnation AI \
  --to B --to-machine BM --to-created-at BT --to-incarnation BI \
  [--apply] [--final] [--rollback] [--capability-file FILE] [--format text|json]

agent-session lineage set-parent CHILD --handover-id H --request-id K \
  --child-machine CM --child-created-at CT --child-incarnation CI \
  --child-runtime-generation G --if-revision N \
  --from A --from-machine AM --from-created-at AT --from-incarnation AI \
  --parent B --parent-machine BM --parent-created-at BT --parent-incarnation BI \
  [--rollback] [--capability-file FILE] [--format text|json]
```

`--handover-id` selects this mode. Reject incomplete or mixed forms, including
`--tmux-bin`, `--clear`, prefixes and caller-selected proof. Never retry as
operator. Use the [managed projection](coordination-interface-v1.md#cli-contract)
for C's ID and default capability file. Text is the default. JSON is the
machine interface. A is P and B is S. With `--rollback`, A is stopped S
and B is resumed P. `--final` previews child discovery or applies a
late-mail pass after forward parent changes. After guarded deletion, the
final apply starts the [close](#closing-the-pair). `--final` conflicts with `--rollback`.

| Operation | Local daemon POST | Additional request fields |
| --- | --- | --- |
| Transfer | `/sessions/{caller}/handover/transfer/v1` | `apply` and `final`, booleans matching flag presence |
| Parent change | `/sessions/{caller}/handover/parent/v1` | `child`, `runtime_generation` (G), `if_revision` (N) |

Send one `Authorization: Bearer` with C's capability. Authenticate the exact
path ID. Both routes take and return UTF-8 `application/json` with
`Cache-Control: no-store` on responses. No query, redirects, duplicate
headers for credentials or media type, or unknown, duplicate, omitted or
null request members. Reject caller attestations on these routes. The host
bearer route `POST /sessions/{id}/lineage/parent/v1` remains separate.

Every request contains exactly the additional fields above plus these six.

| Member | Value |
| --- | --- |
| `schema_version` | `agent-session.domain-handover.v1` |
| `handover_id` | H, a canonical lowercase hyphenated UUIDv7 for the whole pair, including reversal |
| `request_id` | K, a fresh UUIDv7 in the same form for each logical call |
| `direction` | `forward` or `rollback` |
| `source` | Identity from A, AM, AT, AI |
| `destination` | Identity from B, BM, BT, BI |

An Identity has exactly four nonempty strings. `machine` is the configured
machine key, `session_id` is the full native ID, `session_created_at` is the
record's full RFC 3339 timestamp including fractional precision and
`session_incarnation` is the exact runtime `launch_id`. For `child` use
CM, CHILD, CT and CI in that field order. G is the child's
positive runtime generation. N is its unsigned `parent_revision`. Use exact unsigned 64-bit JSON integers for G and N at every hop.
Keep full creation precision in the operation binding even where lifecycle
policy uses whole seconds.

### Responses

HTTP 200 returns `{"ok":true,"data":...}` for a result. HTTP 202 indicates
[work in progress](#deadlines-and-limits) for either operation. A refusal returns
`{"ok":false,"error":{"code":...,"message":...,"details":...}}`.
`message` is a safe local diagnostic. CLI JSON adds `schema_version` of
`cli.agent-session.message-transfer.v1` or `cli.agent-session.lineage-set-parent.v1`
to the result or error envelope. Text renders the same outcome, codes
and authorized details, including scan errors. HTTP 200 exits 0, including partial transfer.

`details` is `{}` except for `current_revision` on an authorized revision
conflict and the following evidence failure. After authenticating C,
checking its current designation and verifying common ownership, return
exactly `machine` and `cause` in `details` for `handover-evidence-unavailable`,
for example `{"machine":"host-b","cause":"incomplete-scan"}`. Use the
configured machine key from the verified owner mapping, never a request
value or a peer's diagnosis. For authority-local failures use its configured
key. Report the first failure in machine-key order when several are known.

| `cause` | Meaning |
| --- | --- |
| `unreachable` | Connection failed or timed out |
| `stage-mismatch` | Missing route, incompatible schema or missing, unknown or different stage |
| `incomplete-scan` | Skipped, unreadable, truncated, oversized or unverified participant scan |
| `coverage-gap` | Missing placement proof, changed scope or excluded child host |
| `policy-mismatch` | Inconsistent lifecycle enforcement |
| `limit-exceeded` | Non-scan evidence or result exceeds a protocol bound |
| `endpoint-unsettled` | Cannot establish a matching, settled [starting endpoint](#starting-endpoints) before binding H |
| `missing-evidence` | Other required proof, trusted transport or durable storage unavailable |

Before those checks or if ownership of the failing machine is uncertain,
keep `details` empty. Never expose another owner's key. The relay and CLI
must construct safe messages from codes and validated fields. Discard raw
peer text, addresses, paths and transport errors.

Both HTTP 200 data objects echo the six common request members. Parent success adds
`session_id` (CHILD) and the committed [lineage](session-lineage-work-v2.md#lineage).
Transfer adds exactly the following fields.

| Member | Meaning |
| --- | --- |
| `applied`, `final` | Requested `apply` and `final` booleans |
| `complete` | Completion at the applied final or rollback pass, subject to [replay after close](#replay-after-close) |
| `remaining_unread`, `other_incarnation_unread` | Unexpired unread counts for A's named incarnation and all other incarnations of A respectively. After close use the recorded evidence |
| `messages` | Array of transfer rows, oldest first |
| `children` | Array of direct children (only outstanding returns on rollback) with `child`, `runtime_generation` and `if_revision` objects, or null without a complete scan |
| `scan_error` | Safe `error` on a failed completion check or an earlier final replay without a journal result. Otherwise null |
| `rollback_available` | Boolean indicating the activated stage supports reversal, independent of current reachability |

Each row contains `source_message_id`, `destination_message_id` (UUID or
null until assigned), `state`, `reason` (code or null) and `receipt` (null
until delivered). Use [transfer states](coordination-mailbox-v1.md#transfer-from-a-stopped-session)
`eligible`, `queued`, `delivered`, `blocked`, `rejected` and `delivery-unknown`.
A receipt has `schema_version` equal to `agent-session.remote-delivery.v1`,
`message_id` equal to the destination ID, `state` equal to `delivered`,
`recipient` (destination Identity without `session_created_at`) and integer
`persisted_at_epoch` in Unix seconds. Include `notification_suppressed: true`
only when suppressed. Expose no message text, sender, subject or digest.

For example, an applied final pass with no new mail can return this result
after the common fields are removed.

```json
{
  "applied": true, "final": true, "complete": true,
  "remaining_unread": 0, "other_incarnation_unread": 0,
  "messages": [], "children": [], "scan_error": null, "rollback_available": true
}
```

## Federation and evidence

### Participants and coverage

The operator declares `handover_participants` in the authority's protected
per-owner configuration. It is a nonempty set of distinct, registered
machine keys. Include C, P, S and every machine that holds or can acquire a
direct child of P, even if stopped or offline. Neither C nor a request can
select the set. The authority records the set and its configuration revision
with H. Keep every member through confirmation of the close, including
after coordinator rotation. To expand, revoke, reconcile and reactivate
with the superset. Never drop an unavailable member to finish.

The authority must account for every owner registry, including retired
registries with retained records, using durable operator placement records.
Exclude a machine only with proof that it has no such child and cannot
acquire one. For a former host require a complete scan under a write fence
before exclusion. For a machine never provisioned for this owner's sessions,
the provisioning record and enforced isolation suffice. A missing grant,
an offline board row or an operator list alone proves nothing.

Only the operator changes placement through protected configuration.
There is no enrollment or invalidation route. Keep all writers capable of
introducing a child fenced on an excluded machine, including local and
operator start, parent change, import and restore. If any writer cannot
be fenced, include the machine. Keep existing operator permissions.

Before enabling those writers, revoke the designation, reconcile, remove
the exclusion and add the machine in one configuration update. The authority
durably records the expanded set and increased revision before reactivation
and writer release. Serialize the update with completion. The operator
must keep placement stable through the [deletion precondition](#before-deleting-p)
and deletion.

Reconcile coverage against the authoritative registry inventory at each
scan. Unknown history, a new uncovered registry or evidence of a child
outside the set blocks completion. Retain P if still present. Report
`coverage-gap` and require enrollment and a new scan before deletion.
A known outside child cannot be moved until its host is enrolled.
Refuse an otherwise authorized request naming an unenrolled host with
`handover-evidence-unavailable` and `coverage-gap`.

### Evidence for one operation

For mail require the authority and the distinct hosts of C, P and S.
For a parent change add the named child's host and required lifecycle
evidence. Apply the same scope to preview, replay, queued work and reverse
effects while H is open. For [close](#closing-the-pair) and
[replay after close](#replay-after-close) use the hosts specified there.
Check membership, owner, grants and stage for those hosts on each
request and again before each effect. Never use a scan as their proof.
Discovery and completion require live scans across the participant set,
including the fresh final pass before deletion. No step probes excluded
inventory machines for stage or liveness. If a fourth host holding a child
goes offline, P can still deliver to S and C can still move a child
on S's host. The fourth host must return to prove completion.

The relay owns the handover journal and routes each operation. Use the
[succession transport](console-succession-stop-v1.md#routes-and-media-type)
credential separation, configured protected peers and pinned routes.
Use POST and the client JSON rules. The capability stays on C's host.
No relay secret reaches a session.

1. C's daemon posts the unchanged request to
   `/api/coordination/handover/{op}/v1` where `op` is `transfer` or `parent`.
   It supplies its machine-bound origin bearer and one
   `X-Agent-Session-Handover-Caller` containing the authenticated Identity
   as unpadded base64url UTF-8 JSON. The relay derives the machine from the
   credential and rejects disagreement. Verify active machine access and
   exact current grants under one owner for C, both endpoints and each
   affected child. A cross-owner messaging allowance is insufficient.
2. The relay contacts the authoritative daemons at
   `/coordination/handover/{op}/v1` with the destination machine bearer
   and `X-Agent-Session-Relay-Token`. Require both and one relay-created
   `X-Agent-Session-Handover-Binding`. Only these internal routes accept a
   binding. It encodes unpadded base64url UTF-8 JSON with `caller` (Identity),
   `owner` (configured principal ID), `machine` (receiver), `op`,
   `body_sha256` (lowercase hex over the exact POST bytes), `nonce`
   (fresh UUIDv7), `issued_at` and `expires_at` (Unix seconds, at most 15
   seconds apart). Reject wrong routes, replayed nonces, future issue times
   and expiry. A retry obtains a fresh binding for the same effect.
3. The internal body contains `request` (the complete client object),
   `step` (`observe`, `prepare`, `commit`, `abort` or `inspect`) and
   `effect_id` (authority-issued UUIDv7 stable for one control, row,
   child, scan or close). For mail use the step-specific fields below.
   Only the parent commit to the child's host takes `runtimes`.
   On `observe` and `prepare` include
   `predecessor_base` at P and `successor_base` at S, both on a shared host.
   These are H's original P and S Identities regardless of direction. Before
   binding use the requested forward identities. Require the corresponding
   [resume evidence](#endpoint-resumes) in `observed` and `prepared`. Resolve targets
   from the authenticated participant set and request.

   Return the same HTTP envelope with `effect_id`, `nonce` and `state` (`observed`,
   `prepared`, `committed`, `aborted` or `absent`) in data. `inspect` reads the durable
   state. A missing entry cannot prove that a delayed prepare will never
   arrive. Persist an abort tombstone to exclude it.
4. On `observe` and `prepare` return `handover_stage`, `runtimes`
   and `children` for `observed` and `prepared` respectively.
   Each runtime contains `identity`, positive
   `runtime_generation`, `role` (string or null), unsigned `display_revision`,
   `lifecycle_managed`, `stopped` and `ready`. The last three are booleans,
   with null management allowed only when enforcement is off. Include only
   locally owned runtimes. On the parent route every required host adds
   just the boolean `lifecycle_enforced` to this evidence. A `prepare`
   reporting an earlier decision returns only `effect_id`, `nonce` and
   `state`. For `commit` and `inspect` see [parent decisions](#parent-decisions)
   and [mail receipts](#mail-receipts). Correlate every answer to the
   authenticated peer, nonce, exact operation and pending step.
5. Include C's daemon in `observe` even when it owns no target.
   Include it in `prepare` for each new mutation. Use `caller` in the binding. Require C's
   exact entry in `runtimes` with current generation, `stopped: false`
   and `ready: true`.
   The origin binds its capability check to the caller and request digest,
   revalidates it and fences runtime replacement through the decision.
   If the origin can no longer verify the capability, pause queued work
   until C authenticates again. A stored digest alone is insufficient.
   The relay compares the returned identity to the authenticated origin
   and fresh designation. A missing, stale or mismatched proof cannot be
   replaced by the original header. Never forward C's capability.

On transfer observation outside a scan the source returns `messages` and both unread
counts in client format, plus `source_revision` on each internal row.
For each selected row, the relay supplies `source_message_id` and
`source_revision` on source prepare. Recheck the locked row, including
its exact recipient, state and expiry. For each child, verify ownership
before disclosing its identity. For a scan use a separate transfer effect
with `scan: true` in the internal body. Require each daemon's `children`
in client format and `scan_complete: true` from a complete locked read.
On rollback require [settled children](#rollback-scan) as well.
Outside a scan the internal `children` array is empty and conveys no
absence proof.

While the source record exists, its daemon calls the native
`delete --if-stopped` verifier with its own executable before admission
and again before deciding each delivery or parent change. It checks
the exact incarnation, termination state,
current and prior runtime identities and associated processes. A status
string, broker retirement or missing process alone cannot prove exit.
The destination daemon separately proves its exact current live runtime
and fresh ready broker. The origin revalidates C's runtime. Even on one host
the relay and both authenticated hops are required.

For a remote parent the child daemon requires the destination daemon's
prepared runtime evidence through the relay. A lineage machine hint,
a board row, a client-supplied generation or a local namesake cannot
authorize the write.

### Deadlines and limits

Allow 15 seconds per relay-to-daemon call, 120 seconds for C's daemon to
the relay and 135 seconds for the client to C's daemon. Use elapsed time
from each call's start. Keep each binding valid for at most 15 seconds.
A longer outer deadline never extends a proof.

After 100 seconds of relay work, start no further steps. For an unfinished
authorized apply or parent change return HTTP 202 by 115 seconds.
Recheck current designation and ownership before disclosing progress. Use
`{"ok":true,"data":...}` with exactly the six common request members and
`state: "in-progress"` in `data`. The operation may already have effects.
C's daemon passes 202 through. The CLI reports temporary failure to obtain
a final result with exit 75, `ok: false`, code `handover-in-progress`
and empty details. Never report a completed parent change on 202.

Retry 202 or a lost outer response verbatim with K. Resume from durable
decisions and reservations after fresh checks. Never start a duplicate
effect. Unresolved decisions still require reconciliation. A preview
timeout or unfinished scan follows the evidence failure rules below.
A scan timeout after delivery preserves the batch result.

| Bound | Maximum |
| --- | ---: |
| Client and origin-to-relay request body | 64 KiB |
| Relay-to-daemon request body, including one delivery | 256 KiB |
| Response body on any hop | 1 MiB |
| Encoded caller and binding header values | 2 KiB and 8 KiB respectively |
| Mail rows per batch | 256 |
| Direct children per scan across all participants, before filtering | 1,024 |
| `settled_children` per host reply, counted separately | 1,281 |

Measure encoded header values and uncompressed UTF-8 JSON bytes before
parsing. Reject content encodings. Enforce the limits while reading and
before sending. The internal request allowance covers a single JSON-escaped
[16 KiB message](coordination-mailbox-v1.md#mailbox-limits-and-state-machine)
and its proof. Other mailbox limits remain in force.

Reject oversized requests before effects. An internal size refusal
for a relay-built request is a proof failure for C. Plan batches against the row
and encoded result limits before admission. If the batch or required
non-scan proof cannot fit, refuse with `handover-evidence-unavailable`
and `limit-exceeded`. Never silently drop rows.

Treat excess in either array, scan byte overflow including the aggregate result,
missing end of input or a truncated scan as `incomplete-scan` on the
responsible host (the authority for aggregate overflow). Apply the
[scan failure rules](#completion-and-missing-evidence).
For an oversized or lost response after a possible mutation, recover by
K as for a lost reply. Never infer non-delivery or send a partial payload.

### Local participant storage

Keep one owner-only decision document per H in `handover-pairs`. A
private `handover-index.json` binds each H to the exact document digest
and length and records its native fences. Registry maintenance reads
the bounded index and inventories partition names without reading the
decision histories. Serialize publication under the participant lock.
Sync a complete replacement in `handover-next.json`, then atomically
replace and sync the index before moving the staged document into its
final location. Sync both directories. The index is the commit point.
Recover only a copy matching the indexed digest. An uncommitted stage
grants no rights. Sync before acknowledging an inspection or replay.

An absent or unreadable pair document never cancels its indexed fences.
Refuse evidence for that pair. If ownership cannot be established,
including a damaged index, unexpected partition or a legacy
`handover.json`, refuse conflicting native writes and skip expiry,
broker pruning and carry-link compaction. Still allow registry locks
and unrelated mail. A lost registry cannot establish a release.

Admit at most 16 unreleased pairs per host and retain at most 256 pairs
including released ones. Before first binding, check both limits and
available filesystem space for the new pair, outstanding reservations
and one atomic replacement. No reservation is made on failure.
For each direction reserve 1,281 effects (1,024 children, 256 mail rows
and one control). Repeated aborts and late batches consume the same
direction's allowance. Never borrow from rollback.

Budget 144 KiB per effect, including its final decision. This covers two copies of a 64 KiB
client object and a 6 KiB decoded binding, plus 4 KiB for fixed fields,
four bounded roles and JSON syntax. Allow one separator per effect and
1 KiB for the envelope, at most 377,785,858 bytes for the two directions
of a pair. Limit the index to 8 MiB. These are local storage limits. The protocol limits above
still apply to every individual call and scan.

Refuse further ordinary preparation beyond a limit with
`handover-evidence-unavailable` and `limit-exceeded`. A full direction
still permits deciding a prepared effect and [closing the pair](#closing-the-pair).
At binding set aside space for one close outside both directions.
Even when both are full, a close must fit. Bound storage for aborted
closes per H. Repeated aborts must not accumulate or exhaust capacity.
Still reject every late or repeated message of an aborted close.
Retain replay protection, including abort tombstones. Only a recorded
close decision releases a committed pair.

### Mutation and recovery

Prepare under native gates. Record a durable reservation keyed by effect,
request digest and exact participant versions before releasing locks.
Conflicting resume, replacement, deletion, role, lineage or mail writes
must serialize with that reservation. Hold no local lock across network
I/O. Gather external evidence, recheck the authorization and reservations,
and resample under the owning locks before deciding. A changed observation
refuses preparation. The authority durably records one commit or abort
decision before informing participants. Reject conflicting decisions.

An error or missing reply to `prepare`, `commit` or `abort` proves
nothing about publication. The daemon checks the binding again after
recording the result. Expiry or 15 seconds elapsed can give HTTP 403
`handover-owner-mismatch` even after a durable decision.

After any such failure or a crash, send `inspect` for the same effect
with a fresh binding. `committed` and `aborted` are final. For `prepared`
finish the recorded decision. `absent` means only that no record exists
yet. The earlier request may still arrive until its binding expires.
To exclude it, record an abort and send `abort` even where the effect
is absent. Its tombstone prevents a late `prepare`. Never abort
after a commit decision. Finish that commit.

A prepared participant with no confirmed decision keeps the fence and requests
reconciliation. Never infer abort from timeout. Only an authenticated
decision permits release. After revocation, internal recovery may finish
an already decided effect or abort undecided work. It cannot start a new
effect, disclose a receipt or authorize another queued row. New effects
always need fresh authorization. Retain decisions through restart.

While a conflicting reservation lacks a confirmed decision, authorized
native writes including resume, delete and role changes refuse without
mutation with `handover-reconcile-required` (CLI exit 75, HTTP 409 where
applicable). This holds during authority outages and after revocation.
Restore the original authority and its complete durable journal, verify
continuity through the last decision and reconcile each effect before
retrying. Before any abort the relay proves continuity through the last decision
using evidence outside the snapshot being restored. A stale backup or
missing journal cannot establish that an operation was undecided. If the decision
history cannot be proved, keep the reservation. There is no timeout, local override or forced release.

### Parent decisions

The child's host owns the write. Check direct parent
by `(session_id, session_created_at)` against A, independently of runtime
proof. Check CHILD, CT, CI, G and N before and under the lineage and sorted
record locks. Preserve [placement, root, depth and cycle checks](session-lineage-work-v2.md#changing-the-parent).
Write B's verified reference, increment N once and retain the result with
the effect. Preserve opener, starter, work, role, budget and immutable
Forge launch context. On retry verify committed readback before returning it.

Finish all checks that can refuse the change in `prepare`. Include
placement, root, depth, cycle, direct parent, N, generation, role and
[lifecycle enforcement](lifecycle-decisions-v1.md#native-writes).
Missing policy evidence refuses the write. Compare `lifecycle_enforced`
across C, P, S and the child before deciding. Report `policy-mismatch`
against the first host differing from the child's host.

When all enforce, run native `Transfer` as C with K, child ID as `work_id`
and B as successor. Classify child and B independently on their owners.
Each owner obtains its configured authority's approval only for its own
managed target. Check generation, source revisions, expiry and exact
target binding. Unknown classification or unavailable evidence refuses
the change. Only when all
are off may the writer omit the lifecycle authority exchange. Always
enforce handover proof, native checks and replay.

Fence each policy through the decision. After all required hosts
answer `prepared`, repeat `prepare` on each host for the same effect
with a fresh binding. Each daemon compares with
its `observe` for that effect. Renew the observation first if it has
expired (120 seconds). Repeat every check, including the authority call.
Refuse approval that expires within the next 15 seconds. Only `observe`
and `prepare` can report `lifecycle-changed`.

The relay may record the commit decision only if all required hosts
answer `prepared` again and at most 15 seconds have elapsed since it
sent the first request of the second round. Use a monotonic clock that
keeps running during host suspension. Never use the wall clock. Check
elapsed time in the journal transaction that records the decision,
as the last step before that transaction commits.

If the deadline has passed, record no decision. Repeat the whole second
round with fresh bindings or abort. Never extend an approval to cover
a delay. After a relay restart repeat the round for undecided work.
A commit decision recorded in time is final.

| Refusal | Host | Step |
| --- | --- | --- |
| `lineage-set-parent-forbidden`, `lineage-revision-conflict`, `lineage-invalid`, `lineage-depth-exceeded` | Child | `observe` or `prepare` |
| `role-requires-root` | Endpoint that has a parent | `observe` or `prepare` |
| `handover-lifecycle-denied` | Child or new parent (S forward, P on rollback) | `prepare` only |

Count every part a host owns. C or the old parent alone cannot report
a lifecycle denial. Treat a code from the wrong host as `missing-evidence`.

After the relay decides to commit, no host can refuse the change for good.
Only the commit to the child's host carries `runtimes`, exactly P then S
in both directions, as returned by the second `prepare`. Match by identity and
use the request direction. Verify ownership, ID, full creation time,
incarnation, generation, role, display revision, readiness and management
against the reservation and effect. A missing, extra or mismatched entry
returns HTTP 400 `handover-invalid`. Leave the effect prepared and write
nothing until a corrected commit arrives.

Write without another authority call. Expired approval, changed policy
or an endpoint exit after the decision cannot prevent the write. If the
child record no longer matches the reservation, the fence was bypassed.
Never overwrite it. Keep the effect prepared. For any refused commit keep
the effect open and report `handover-reconcile-required`. Lock timeouts,
expired bindings and storage failures are temporary. Inspect and retry
the same commit with a fresh binding.

Only `commit` and `inspect` of a committed change on the child's host
return `lineage`. Return the complete object saved with the effect even
if the child has since changed.

## Order and retry

Persist H and each K before sending. Bind H on first forward apply to the
owner, participant set, exact P and S and their verified runtime generations.
Exclude concurrent handovers by machine, ID and full creation time across
all incarnations.
Keep this binding through forward completion. Verified P deletion or
completed rollback permits a [close](#closing-the-pair). Neither alone
releases the pair.

Bind K to C, route and every request field. A preview observes only and grants no rights.
It reports eligible or blocked rows without queuing, consuming exceptions
or reserving the pair. Never use its K to apply. Retries with identical inputs
recover the same effects after fresh authorization. Different inputs under
one key conflict. While H is open a newly designated C uses fresh keys after
reconciliation. It cannot replay the former actor's receipts or bypass a
pending effect. Deduplicate effects across keys. Retry with K only while
selectors are unchanged. On `session-incarnation-conflict` refresh the
exact runtimes and follow [endpoint resumes](#endpoint-resumes) before
continuing with fresh keys.

1. Disable [automatic recovery](#automatic-recovery) on both endpoints.
   Establish S's readiness. Have P handle [blocked mail](#carries-and-blocked-mail),
   then stop P under existing authority. After interruption look up the
   exact runtimes and verify the intended state
   before repeating either operation. Never start a second successor.
2. Apply P to S without `--final`. Snapshot eligible IDs and revisions for
   K, including the empty set. Retry K to settle that batch. A new pass
   uses a new K. Permit child changes after the initial applied batch has
   settled, even if new mail arrived. Exclude verified replies to H's
   copies from non-final batches and keep counting them as unread. Resolve
   blocked or rejected unread rows and make a fresh pass before advancing.
3. Preview `--final` without `--apply` to discover direct children. Move
   each with its own K and N. A known child can move without waiting for
   discovery elsewhere. Check its exact parent under lock even if scanned.
   Repeat an unanswered call verbatim. A committed retry returns its result
   before testing the obsolete N. Refresh after a competing change.
4. Apply with `--final` and a new K for late mail, even after an empty
   first pass. Retry K for pending delivery. Move any remaining children
   and use a fresh K for new arrivals or another final batch.
5. Retain P for rollback. Before deleting P, the operator must follow
   the [deletion precondition](#before-deleting-p).

### Opening control

For the first forward apply the relay may use one transfer effect to
open H, even with a nonempty batch. Omit both `source_message_id` and
`source_revision`.
While this control is prepared but undecided, refuse other effects on
the same endpoints with `handover-reconcile-required`. Its commit reserves
the pair only. It moves no mail and needs no receipt. Wait for commit on
every required host before sending rows under the same K with distinct
effect IDs. An aborted control leaves no reservation. Send no rows.
Keep its record and use a new effect ID for another attempt. Each attempt
uses one of the direction's 1,281 effects.

### Completion and missing evidence

While H is open refresh counts on each transfer result, including replay.
An ordinary forward pass returns `children: null`, `scan_error: null` and `complete: false`.
A final or rollback preview scans without moving mail. A final or rollback
apply settles its mail batch independently, then checks completion. On
retry settle any pending close first. While H remains open, recover the
batch by K and repeat the scan with fresh evidence. After the decision
to commit the close use [replay after close](#replay-after-close).

A failed preview scan refuses with `handover-evidence-unavailable`.
Check C and ownership again before returning results. Never disclose
children or receipts on failed authorization.
If only scan evidence is unavailable after apply, preserve the 200 batch
result, put `handover-evidence-unavailable` in `scan_error` as an error
object, set `children: null` and `complete: false` and audit both outcomes.
Never imply that a committed delivery was refused.

For each scan verify coverage, ownership and stage and read every participant,
including hosts with no known children. Compare exact parent ID and full
creation time in every session record, regardless of machine hint or
runtime state. Serialize the snapshot with placement, start, restore,
reparenting and mailbox admission using the reservation protocol. A
skipped record, changed scope, missing proof or unreachable member blocks
completion. Before deletion keep P. Restore the identified host or correct
coverage and retry. After deletion [close even on scan failure](#proof-of-deletion).
Never turn a partial result into `[]` or reuse an earlier scan as fresh proof.

Finish only on an applied final or reverse pass with both unread counts
zero, no unresolved delivery, a complete scan and `children: []`. Only
then return `complete: true`. This covers admitted mail at that instant.
While H remains open repeat for later admissions. Keep P until rollback
is no longer needed.

### Before deleting P

This is an operator precondition. After a resume of P under H the fresh
final pass is refused. Keep P and use [rollback](#rollback-before-deletion).
If reversal is unavailable, keep H open and retain both sessions.

Once rollback is no longer needed, pause
placement changes and competing writers on all participants, including
start, restore, reparenting and further handover changes. Have C run a
fresh forward `message transfer --final --apply` under H with a new K.
Verify current coverage, `complete: true`, `children: []`, both counts zero,
no unresolved delivery and `scan_error: null`. Keep changes paused through
[guarded deletion](../runbooks/session-lifecycle.md#delete-only-an-already-stopped-session)
of that exact P with `--if-stopped`, `--expected-incarnation` and
`--if-unread-empty`. On refusal, delay, changed state or any uncertainty
about coverage or quiescence, keep P and repeat the check after repair.

The scan reservation ends before deletion. No cross-host fence connects
the two operations. Native delete checks local mail under lock but searches
only its own state directory for children and skips unreadable records.
A remote restore or parent change after the scan could therefore leave an
orphan when deletion ends rollback. The local guard cannot prove
cross-host quiescence and does not check the operator's final pass.
H grants no delete permission.

While H is bound, refuse native deletion of S. P's host permits only
the guarded form above, with a committed forward effect, no undecided
effect and no committed reverse effect under H. Check all incarnations
for unread mail. Once P's host holds a committed reverse effect, refuse
every form of P deletion, including guarded deletion, without change.
Return `handover-reconcile-required`. Explain that rollback has begun
and P can be deleted after rollback completes and the pair is released.
Then ordinary deletion rules apply. If rollback cannot finish, retain
both sessions and keep H open. Deletion provides no other way out.

### Proof of deletion

Before deleting P verify its complete resume chain and save the chain
and deletion intent with H. Settle durable proof after the exact record
is gone. Keep P's full Identity with its last incarnation. A missing
record alone proves nothing. Native deletion can still occur after
a resume or failed attempt on P. Only the proof below lets that H close.
It authorizes no mail or child move and cannot make the deletion correct
after the fact.

After deletion C repeats the forward `message transfer --final --apply`
under H with a fresh K. Name P's last incarnation in `source`. A different
incarnation gives `session-incarnation-conflict`. Preserve the replay
rule for an identical recorded K. Refuse a new forward transfer without
`final`, a parent change or a rollback on this proof. For rollback use
`handover-rollback-forbidden`.

Only for a forward transfer with `final: true` after a committed forward
effect, P's host substitutes `predecessor_deleted` for P's runtime in
`observe` and `prepare`, including the scan and close. Omit this member
elsewhere. It is one full Identity, never null. Keep any entries for S
and C in `runtimes`. Return `predecessor_resumes` even for an empty chain.
The relay requires the proof to match `source` and the record tip R in
[chain verification](#chain-verification), or the base for an empty chain.
Any of the four settled outcomes qualifies. A deleted P is no longer an
endpoint. A pending attempt still blocks. A missing chain, mismatched tip,
both proofs (runtime and deletion) or neither gives `missing-evidence`
on P's host. A recreated session cannot stand for P.

Return `messages: []` and zero for both unread counts. Both count P.
The guard proved its mailbox empty and later mail to P is refused.
Neither mail at a recreated ID nor S's mail affects these counts.
Require the usual live destination checks for S. Move no mail.

Scan as usual and close even if a child still names P or the scan fails.
Deletion has ended rollback. Return `complete: false` in either case.
List remaining children for repair through the ordinary operator route.
On scan failure return `children: null` and set `scan_error`. More than
1,024 children across participants is `incomplete-scan`.

Before the first close `prepare` the relay durably records the result
in the journal entry that opens this close for K. The `predecessor-deleted`
close target holds `children` and `scan_error` exactly as for the client.
Use an array of `child`, `runtime_generation` and `if_revision` objects
or null, and the safe error object or null, respectively. Store no peer
text, title or path. Send neither field to hosts. Never replay or reuse
an aborted close's scan. The next close takes and records a fresh scan.

### Closing the pair

Only the internal transfer body takes `close`. Omit it except for
`predecessor-deleted` or `rollback-complete`. Use a distinct `effect_id`
and the usual `observe`, `prepare`, `commit`, `abort` and `inspect` steps.
Carry no row, child, receipt or `scan`. Client shapes do not change.

Send the close to C's host and every host with a committed effect under
H, including a former C's host. A host with such an effect but no C, P
or S returns `runtimes: []`, `children: []` and no resume chain on
`observe` and `prepare`. Without either an identity in the operation or
a committed effect, refuse the close with HTTP 403 `handover-owner-mismatch`.
Keep both token checks and verify the binding, owner and exact operation.

Start `rollback-complete` in the same applied pass that proves
`complete: true` with every forward child returned or settled. If
interrupted, continue on the next authorized request under H. A rollback
recorded complete without a close still needs one. For this close use
the following checks. Other hosts rely on the recorded relay decision
without checking children again.

| Host | Refuse `prepare` with `handover-order-invalid` when |
| --- | --- |
| P's host and S's host, each | An effect under H is undecided locally or no reverse pair effect has committed locally |
| Every other close participant | An effect under H is undecided locally |

Only the relay's recorded commit decision releases H. Neither a timeout,
a missing session nor an older journal releases it. On `commit` mark
the pair released and remove its fences. Keep replay records. A released
H accepts only `inspect` and replay and never opens again. An offline
host keeps its fence until it receives the decision. Admit another
handover with either endpoint only after all close participants confirm
commit.

### Replay after close

Once the relay durably decides to commit the close, answer each recorded
K from its journal. Continue sending the decision to outstanding hosts
without delaying the answer. An undecided close must first be settled.
An aborted close leaves H open.

Require fresh authorization, the same C, route and identical inputs.
Check C and ownership again before disclosure. A new or former C gets
no receipts. Audit the answer as a journal replay. Never start another
effect, count, scan or mail move. Return only that K's rows. These
answers describe the close and say nothing about later mail or moves.

Both transfer counts are zero. After `rollback-complete` the rollback
answer uses the values proved when the close began. Only a repeated
rollback transfer reports completion, even if it was incomplete at first.

| Recorded K | After `predecessor-deleted` | After `rollback-complete` |
| --- | --- | --- |
| Rollback transfer | No such K | Its rows, `complete: true`, `children: []` and `scan_error: null` |
| Forward transfer without `final` | Its rows, `complete: false`, `children: null` and `scan_error: null` | Same |
| Forward final transfer other than the committed close, including an aborted close | Its rows, `complete: false`, `children: null` and the error below | Same for every forward final transfer |
| Parent change | Recorded forward move | Recorded move in either direction |
| Forward K that opened the committed close | Its exact result, including `complete`, `children` and `scan_error`, even if an operator has since moved a listed child | No such K |

For a parent change ask only the child's host with `inspect`. If it
cannot be reached, report the ordinary evidence failure naming that host.

For any forward final transfer that did not open the committed close,
set `scan_error` to
`handover-evidence-unavailable` with `missing-evidence`. Use the relay's
own configured machine key. Its journal lacks that result. Explain that
H is closed and repeating K cannot change the answer. This does not
reopen H or undo a `complete: true` reported before deletion or rollback.

| Other request after either close | Refusal |
| --- | --- |
| Same K with changed inputs | `handover-binding-conflict` |
| New forward transfer | `handover-order-invalid` |
| New rollback K | `handover-rollback-forbidden` (repeat reversal) |

A new parent change cannot use a released H.

### Automatic recovery

Automatic resume must stay off for P and S until the close releases
the pair. Forward completion alone does not release
the pair. Boot recovery and automatic account recovery can relaunch a
runtime independently of quota auto-resume. Disable quota auto-resume,
exclude both endpoints from boot recovery and quiesce automated relaunches
before stopping P.

Part 1 requires each owning daemon to verify this under the endpoint lock
on observe and prepare. At first apply, even for an empty batch, use the
durable pair reservation to block re-enablement and automatic work,
including queued account switches, before any automated stop or launch.
Enforce it in the scheduler, boot recovery and account recovery paths
under the session lock, including after restart or authority loss.
Refuse handover admission while automation is enabled or in flight
(`handover-order-invalid`) or unverifiable (`handover-evidence-unavailable`,
`missing-evidence`). Only separately authorized manual recovery may resume
an endpoint. H grants no such permission.

### Endpoint parents

Managed handover requires both P and S to have no parent, even when
[`coordinator_requires_root`](../runbooks/operator-rules.md) is false.
Each owning daemon checks its own record under the session lock on
`observe` and `prepare`, before the first binding in each direction and
again before deciding every effect while the endpoint exists. With both
endpoints at the root, neither can
descend from a child being moved. This excludes cycles through that child
and its new parent without a remote ancestry walk. The native limits on
checking remote depth and unrelated cross-host cycles remain.

Refuse a parented endpoint with `role-requires-root`. An initial refusal
leaves no reservation or fence. P remains available for ordinary recovery.
While the pair is reserved, fence every writer that could give either
endpoint a parent, including parent changes, import, restore and resume.
If a parent is found after binding, keep H and its fences, leave the step
pending and preserve the direction and all prior decisions. Name the
affected endpoint as predecessor or successor only after the
[disclosure checks](#responses). Keep `details` empty.

The pair fence permits an authorized operator to clear that parent with
the [native parent writer](session-lineage-work-v2.md#changing-the-parent).
Reconcile conflicting effects first. Keep the ordinary authority, revision
and lifecycle checks. After verified readback repeat both endpoint checks
and continue the same forward or reverse step under H. A denied or
unverified repair leaves the step pending. H grants no repair authority.

### Starting endpoints

Before binding H, check both endpoints on every forward preview and again
on the first forward apply, even with no mail. Each owning daemon checks
on `observe` and repeats on `prepare` for apply. Read the session record
and committed broker registry under their native locks. Verify the requested
machine against the owner and the full creation time against the record.
Require the record and registry entry to agree on the requested session ID
and incarnation and on the record's positive runtime generation.
A heartbeat index alone cannot prove this.

Require native stopped proof for P and a revoked broker (state `stopped`
and empty capability digest). Require the exact live S with a fresh ready
broker. For each endpoint prove that no earlier resume is unsettled, including
any launch, carry, cleanup or restoration that could still change the
result. An empty history under H cannot prove this. A ready broker can
precede launch success.

Only a successful response attests these checks. The authority requires
both proofs and matching endpoint observations through preparation.
Fence changes through the binding decision under [mutation and recovery](#mutation-and-recovery).
On failure refuse before binding H, reserving the pair or changing mail,
outbox or lineage. Never bind a separate starting broker.

For rollback verify the [chains](#chain-verification) from the existing
bases. Check the registry against each verified tip on both calls.
Require the same revocation proof for stopped S and live readiness for
resumed P before binding the reverse pair or closing forward admission.
Missing revocation proof blocks reversal with `handover-evidence-unavailable`
and `missing-evidence`. Never reset a chain at reversal.

### Endpoint resumes

Each owning daemon records every [native resume](coordination-mailbox-v1.md#same-session-resume-continuity)
attempt under H, even with no mail. In `observed` and `prepared`
responses to `observe` and `prepare` return `predecessor_resumes` at P
and `successor_resumes` at S, both when colocated. Each is an ordered array of settled steps from the corresponding
immutable base. Return an empty array only for an unchanged endpoint.
A pending attempt blocks both calls, even if its record appears unchanged.

Track the prior session record R(N) separately from the prior broker
B(M). Initially both are X(N). Y(N+1) is the new attempt. Each step
contains `from` (B) and `to` (Y) Identities, their respective positive
unsigned 64-bit `from_generation` and `to_generation`, and `outcome`.
The four outcomes are defined in [chain verification](#chain-verification).
Only `failed-restored` also contains `restored` with the prior record's
`identity` and `runtime_generation`. Only `failed-record-only` also contains
`launch_state` equal to `stopped` or `never-launched`.

#### Native evidence and settlement

Before any writer can publish Y, including provider setup, persist an
attempt bound to H, R, B and Y outside `session.json`. Save the prior
record, B's native evidence and the carry history boundary. For a record,
save its identity with machine and full creation time, its generation,
its current and prior native runtime identities and its stop state. Never
save its title, arguments or environment values. Serialize
launch, cleanup, recovery and replacement under the owning locks.
Fence late writes, including delayed spawn, provisioning and restoration.
Retain the proofs and settle once before admitting another attempt.

Part 1 must durably mark Y as not yet spawned before the first Y record write.
Only the exclusive native spawn path may consume this marker, durably
before invoking tmux. Bind the launch to recoverable native evidence
independent of the session record. Refuse handover admission on a host
that cannot provide this guarantee. Refuse launch if it cannot persist
the evidence.

A session that no H binds may launch without saving the attempt only if
no stale proof can survive. Only a missing file counts as absent. Refuse
an already consumed or settled attempt. If saved evidence
cannot be read or validated before spawn, or saving the consumed marker
fails, remove the file and confirm its absence before invoking tmux.
Do the same before leaving an attempt unrecorded
unless the file is absent or readable evidence already shows a gap.
If removal or verification fails, refuse the launch with
`resume-evidence-unavailable`. An unrecorded launch stays unproved.

Commit broker replacement, its attempt reference and all
actual carries in one registry transaction. Reconcile a stale heartbeat
index from the committed registry before using the broker.

- For `never-launched`, require the intact unconsumed marker with spawn
  fenced out, or definitive native evidence that no runtime was created
  and none can still start. Persist the launch-specific never-launched
  marker on a kept Y for native resume and stopped checks. The old record's
  marker or runtime identity cannot prove anything about Y.
- If creation cannot be excluded, recover Y's exact native identity from the
  retained launch evidence or capture and persist the verified live Y.
  To settle a failure, use existing authority to finish any interrupted
  termination. Prove Y and all associated processes stopped, then clear the
  termination marker before settlement and transfer preview. Preserve
  prior process proofs. Never delete a session to clear the marker.
- A running Y can settle as `resumed` only with the exact live runtime,
  fresh ready Y broker and native success evidence for broker activation,
  runtime release and any required bridge confirmation and record write.
  Never promote a known failed launch. Otherwise keep it pending while
  the operator finishes recovery or stops Y. Fence completion before
  abandoning a proved unfinished attempt. Preserve a durable success
  across a lost reply or subsequent exit. Verify current state separately.
- Read back the exact record and registry. Require the saved pre-launch
  record for restoration or Y's exact identity and generation for retention.
  If B remained, prove its identity and generation unchanged and prove
  no carry occurred for this attempt.
  Exclude late publication and any usable Y capability. If Y replaced B,
  prove Y's broker revoked for either failed outcome, even if R was
  restored. A failed or skipped revoke call supplies no proof.

If cleanup finds tmux stopped without a saved Y identity, native recovery
can return `RuntimeIdentityUnavailable`. A missing pane, an empty process
scan, an operator statement or a timeout cannot prove exit or
non-creation. A reboot can prove exit only through the
[boot ID rule](#boot-id-rule). On missing or conflicting evidence return
`handover-evidence-unavailable` with `missing-evidence`. Restore access to
the original evidence and retry native reconciliation. If proof cannot
be recovered, keep the attempt pending and both sessions fenced.

#### Boot ID rule

Save the host's boot ID with the attempt before the launch. When the
saved and the current boot IDs are both readable, valid and different, a
launch that consumed its marker and never saved an identity counts as
stopped. A missing, unreadable or malformed boot ID on either side proves
nothing. Equal boot IDs prove nothing either.

A state directory belongs to one host. Sharing it between hosts is not
supported, because another host's boot ID would pass this comparison.

#### Evidence gaps

Evidence has a gap when it does not cover some earlier launch. A session
has one when no readable evidence exists, when its evidence names another
creation of the session, or when its committed record or broker is not
where the saved attempts lead. Every broker move stores a link to the
move in the same registry transaction. A release that does not know the
link drops it when it saves the registry, so a missing link is a gap too.

A gap ends only when a resume that was recorded completely settles as
`resumed`. That evidence names the exact record and the exact committed
broker of the resume. If either one later differs and no attempt explains
it, a new gap starts. `failed-kept`, `failed-restored`,
`failed-record-only` and a result without a step never end a gap. An
attempt that is known to be pending stays pending after the gap ends.

This rule relies on the session record lock. Every launch holds it from
the first write of Y to the end of its cleanup, so a later resume starts
only after each earlier launch has finished or left its own evidence. The
carry history starts at the resume that ended the gap. Claim nothing about
earlier carries.

A session created by a release that saves this evidence starts without a
gap. A session from an earlier release must be resumed once by such a
release before it can take part in a handover. The same applies after a
downgrade.

#### Resume exits

R, B and Y include the generations defined above. Mail identifies the
holder of rows eligible for this carry. Rows that did not move retain
their actual incarnation. Read the table after applying the native proofs
above. Before replacement, R means no step and Y means `failed-record-only`
on failure. After replacement, R means `failed-restored` and retained Y
means `failed-kept` on failure. A no-step result preserves both prior
positions. Audit it without appending a step or erasing any earlier failure.

| Row | Exit or interruption | Record | Broker | Mail | Settlement |
| --- | --- | --- | --- | --- | --- |
| 1 | Running no-op, preflight refusal or error before any Y record commits | R | B | B | No step. Metadata writes and broker retirement do not change either identity or generation |
| 2 | Provider setup already wrote Y, then account recovery, bootstrap or the main launch-record write fails | R if restored, else Y | B | B | No step for R, `failed-record-only` for Y, never launched |
| 3 | Activity activation fails without restore | Y | B | B | `failed-record-only`, never launched |
| 4 | Coordination directory preparation fails, restore results ignored | R or Y | B | B | No step for R, `failed-record-only` for Y, never launched |
| 5 | Launch fails without creating a runtime | R or Y | B | B | After restore attempt, no step for R or `failed-record-only` for Y with non-creation proof |
| 6 | Timeout, wait error or invalid launch identity. Cleanup cannot capture Y, including an already absent pane | Y | B | B | Pending until exit or non-creation is proved, then `failed-record-only` |
| 7 | Possible launch, failure to save the launched identity, or provisioning refusal before registry commit | Y | B | B | Early cleanup error leaves `failed-record-only` after stop proof. Successful cleanup continues at row 8 |
| 8 | Pre-commit cleanup finishes, revoke runs or is skipped, restore attempted | R or Y | B | B | No step for R, `failed-record-only` for Y. Require unchanged B and no carry even on revoke error |
| 9 | Registry committed but index publication, broker gate or activation fails | Y | Y | Y | Early cleanup error goes to row 11, successful cleanup to row 12 |
| 10 | Runtime release, bridge wait, validation, process publication or record write fails | Y | Y | Y | Same cleanup exits as row 9 |
| 11 | Post-commit cleanup returns early without restoring | Y | Y | Y | Pending until stopped and revoked, then `failed-kept` |
| 12 | Post-commit cleanup finishes, revoke and restores attempted | R or Y | Y | Y | Pending on unproved revocation, then `failed-restored` for R or `failed-kept` for Y |
| 13 | Record restore write returns an error after Y committed | Y | B or Y | Same as broker | `failed-record-only` with B or `failed-kept` with Y |
| 14 | Activity or startup artifact restore fails, or both fail | R or Y | B or Y | Same as broker | Repair separately. Preserve the record and broker result from rows 4, 5, 8 or 12 |
| 15 | Launch succeeds, even if checkpoint cleanup or startup projection fails | Y | Y | Y | `resumed` on durable native success |
| 16 | Later readiness wait returns `resume-not-ready` on exit, timeout or probe error | Y | Y | Y | Preserve proved `resumed`, otherwise reconcile |
| 17 | Crash or lost response between any writes or on return | R or Y | B or Y | Same as committed broker | Reuse durable settlement or recover by exact readback and launch evidence. All four failure combinations above apply |

In row 1, include a failed first write of Y. The resume sidecar is
written before `session.json` and does not establish the launch.
Rename is the last fallible operation in the atomic record writer.
A returned write error leaves the previous document in place. In row 2
the app-server setup in `prepare_resume_runtime` can already have saved Y
before `write_launch_record`. Never classify by the outer error alone.

For rows 7 and 11, cleanup can fail while persisting identity, writing
the record, terminating or verifying exit. A normal rollback attempts
revocation, record, activity and artifact restoration in order even if
one fails. On interruption inspect each commit under lock. Never repeat
a restore solely because its reply was lost. Repair partial sidecar and
startup state before retry. A missing proof always overrides the table.

#### Chain verification

On both calls the authority starts R and B at the immutable base.
For each step require `from` and `from_generation` to match B, native
stopped proof for B and stopped or never-launched proof for R. Check
unchanged machine, ID and full creation time and a fresh launch ID.
Require `to_generation` exactly one above R's generation. Reject overflow.
Apply exactly one rule per step in the authenticated daemon's array.

- `failed-record-only` advances R to Y. Require the stated launch proof,
  kept Y readback, unchanged B and no carry. B remains the next `from`.
- `failed-restored` advances B to Y. Require `restored` to equal R exactly.
- `resumed` and `failed-kept` advance both to Y. Only `resumed` can supply
  an eligible endpoint after a step.

For example, consecutive record-only failures can leave B at X(N)
while R advances through Y(N+1) and Z(N+2). The next attempt starts
from broker X and targets N+3. After restored Y(N+1) followed by a
record-only Z(N+1), B is Y and R is Z. The next attempt starts from Y
and targets N+2. Equal generations never make those identities equal.
If record-only Y is followed by kept broker Z(N+2), both positions move
to Z. Another record-only failure advances R to N+3, leaving Z as the
broker for the next attempt at N+4.

Only an actual broker replacement carries eligible unread rows from B
to Y. A restoration never moves them back. The next replacement starts
at the last broker, skipping record-only attempts **for mail only**.
Retain each actual carry, copy ID, original receipt, expiry and revision
history. Never recopy from an earlier broker, invent a carry or reset a
transfer limit. Apply the [carry checks](#carries-and-blocked-mail) at
every step. Uncarried unread rows still count against source completion.

Require H's recorded chain as an exact prefix and identical evidence on
observe and prepare for an effect. Reject gaps, forks, reused
launches, recreation and stale selectors. For each remaining endpoint
both broker and record must end at the requested current runtime and
verified generation. A failed step cannot be the endpoint.

Require P unchanged and stopped and S ready for forward work. While P's
record exists, any settled step on P, even a failed one, rules out forward
mail, parent changes and the final pass. Stopping P again cannot undo
new mail, children or actions. Only [proof of deletion](#proof-of-deletion)
can replace these checks for P, solely to close H.

Rollback requires stopped S and a successfully resumed, ready P.
An unavailable proof or pending outcome blocks advancement.
Continuity never substitutes for native broker replacement checks or
current stopped and ready proofs.

Reconcile or durably exclude attempts against prior runtimes first.
Never redirect prepared work. With fresh grants and a new K naming the
current runtimes, the next authorized mutation advances only the verified
tips under H's pair fence. Preserve old keys, receipts, child revisions,
spent returns and phase even after a lost response. Preview never advances
H. Neither endpoint's restart can reopen forward admission or a closed H.

## Mail, replies and return evidence

Use the [stopped transfer rules](coordination-mailbox-v1.md#transfer-from-a-stopped-session)
for selection, ordering, category, expiry, quota, notification, provenance
and already-forwarded copies. A refusal leaves the source unread. Never
move read, acknowledged, expired or quarantined rows. An unread row under
another incarnation counts against completion and cannot be selected by
changing the request's incarnation.

For each mail row persist H, direction, exact endpoints, source message ID
and revision, original ID, body digest, expiry, destination copy ID and
admission receipt. Preserve the association for a verified already-forwarded
copy too. Index by source creation identity and message ID across retries,
keys and handovers. Preserve child before/after references and revisions
similarly. Keep body-free evidence independently of terminal row compaction
until P is deleted and every in-flight effect has settled. Never reuse a
spent return or allow delayed traffic to reopen a closed H.

### Mail receipts

On row `prepare` the source selects a stable copy ID and returns
`delivery`. It contains `envelope` (the [stopped-source envelope](coordination-federation-v1.md#stopped-source-transfer)),
`source_message_id`, `source_revision` and `kind` (`ordinary`, `reply`
or `return`). For `reply` and `return` include `forward_effect_id`.
For `reply` also put the admitted reply's original `reply_to` in
`reply_copy_id`. Append the verified collection hop. The delivered copy
itself has no reply link. For `return` keep the `forwarding` chain ending
at S. The authenticated delivery records the terminal S to P leg.

Across hosts the relay passes `delivery` unchanged to the verified
destination on `prepare`. For `reply` and `return` verify the committed
forward effect in the journal and require its exact `forward_receipt`
beside `delivery` in the body. Refuse `forward_receipt` for `ordinary`.
The receiver checks it against local settlement or admission. Neither
`receipt` nor `runtimes` belongs inside `delivery`.

For a new copy the destination reserves mailbox capacity at `prepare` through the
decision. Later arrivals cannot cause a decided commit to fail on quota.
Commit there first. Store copy and receipt together once. Relay the exact
persisted receipt as `receipt` on source commit. Only then settle the
source. A queued or uncertain row stays reserved and unread. Prevent a
resume carry from exposing an unsettled duplicate.

When both endpoints share a host one `prepare` and one `commit` cover both.
Return the same `delivery` without `envelope.body`. Keep the copy ID,
original message ID, body digest, expiry and revision as journal evidence.
The body stays local. Never send this `delivery` back. Local copy, proof
and source settlement share one registry commit.

Destination `commit` returns `receipt`, including on a shared host.
`inspect` of a committed row returns that same receipt at the destination
and at the source once settled. A control has no receipt. Neither do
`prepared`, `aborted` or `absent`.

Only mail row `prepare` returns the following errors. Use `details: {}` and
classify by code. This is the last point where a row can be refused.
These errors do not refuse the client request.

| Code | HTTP / exit | Row state |
| --- | --- | --- |
| `message-forward-loop` | 422 / 65 | `blocked` |
| `message-forward-invalid` | 422 / 65 | `blocked` |
| `message-forward-depth-exceeded` | 422 / 65 | `blocked` |
| `message-transfer-destination-conflict` | 422 / 65 | `blocked` |
| `quota-exceeded` | 422 / 65 | `rejected` |

Abort on every host that may have recorded the effect. Report the row
and continue. Retrying it after abort requires a new effect ID. Each
attempt uses one of the 1,281 effects for that direction.

The ordinary [destination exclusion](coordination-federation-v1.md#destination-exclusion)
request requires a live sender. A stopped source cannot use it. Keep
the same exact receipt checks but use handover `inspect` and `abort`
with fresh bindings for the same effect to prove delivery or durable
exclusion. After a commit decision finish the commit.

On a lost response, inspect the destination by effect and copy ID. Settle
from matching proof or obtain durable exclusion of that attempt before
retrying a rejected row. Never mint a new copy for an uncertain result.
If proof is unavailable, retain both records and the reservation. Reconcile
in-flight forward attempts before permitting resume to expose mail or
starting the reverse direction. This rule also covers expiry during transit.

### Already forwarded copies

For an existing copy source `prepare` sets `already_forwarded: true`
inside `delivery`. Omit the member in every other case. Use that copy's ID. Rebuild
the envelope from the recorded forward without adding a hop. Return
`delivered` with reason `already-forwarded` on settlement. A handled
copy counts. Store no new copy, use no quota and send no notification.

The receipt's `recipient` names the launch of S in this effect.
`message_id` and `persisted_at_epoch` are the existing copy's ID and
original time, which can predate H. The receipt proves S holds or has
handled the copy. It does not identify the first launch to receive it.

Across hosts the destination matches its own admission record against
the copy ID, exact recipient, original message ID and body digest. On
a match commit returns the receipt above. Without a match refuse marked
`prepare` with HTTP 503 `handover-evidence-unavailable` and `missing-evidence`.
Leave the source unread. Never create a copy from a marked delivery.

In one registry make one lookup under one lock. It decides both the
marker and the copy to settle. Do not check again at the destination.
Keep a match through commit or abort, even during cleanup. With no match
prepare an ordinary unmarked forward. This lookup miss alone never gives
`missing-evidence`. Other missing evidence still stops the relay.

A hop has no creation time. Keep its shape. Compare as follows.

| Reused ID | Required evidence |
| --- | --- |
| P | The source row belongs to the exact launch of P. A resume never carries older mail into a recreated session |
| S, unread copy | The copy belongs to S's current launch, including verified carries within that session |
| S, read, acknowledged or transferred copy | An earlier launch of the same S counts. A copy stored before S's record was created does not |

In `forwarded_copy` apply the resume carry comparison (`persisted_before`)
to every match, including ordinary `message transfer` outside H. Prepare
a new delivery for an older copy. The relay rejects an already-forwarded
receipt with `persisted_at_epoch` before S's creation, and a return whose
P hop has `forwarded_at_epoch` before P's creation. Compare in whole
seconds at the relay and accept the same second. The daemon uses the
finer comparison.

### Carries and blocked mail

At construction, relay and ingress validate the envelope's
[recipient transfer chain](coordination-federation-v1.md#message-categories-and-recipient-forwarding).
Accept `controller == from` for an exact same-session resume carry even
when the hop forwarder runs elsewhere. Check machine, ID, incarnation
transition, copy ID, increasing revisions, time and the eight-transfer
bound. Carry history grants no authority.

For H's copies link the original
receipt through every verified carry to the exact copy at reply time or
the current unread copy at return time. For a reply S's host verifies
the original copy's carries locally. For a return of an already forwarded copy
apply the [retained history rule](#retained-history-on-return). Record a return against the
original receipt once. The terminal return travels separately, so the
carried hop is history, never a carry supplied for a new recipient.
Reject a forged or broken chain. Uncarried unread rows still count
against completion.

Except for the verified reply below, unread S-authored mail on P and
P-authored native mail on S meet the ordinary loop check in their respective
directions. Report `blocked` with `message-forward-loop`, retain the
unread original and audit the ID, revision and direction. Never auto-read,
acknowledge, discard or claim delivery. Before stopping either source,
have its recipient handle such mail through its ordinary inbox. C gains
no inbox access.

If found after stopping P, keep the forward pass open. Before any apply
P can resume to handle it and the move can restart with fresh identities.
After apply use rollback when available to restore P's inbox. For a blocked
reverse row, reconcile pending work, resume S under existing authority,
let S handle the row, stop S again and continue rollback under H. When
handling is unavailable, retain the block until ordinary expiry. Record
handling or expiry separately from transfer and refresh with a new K.
Neither case grants another loop exception.

### Two exceptions to the loop check

Ordinary forwarding compares machine and session ID across incarnations.
Keep that comparison. At construction, relay validation and ingress allow
only the following two proven repetitions. Verify the preceding chain
as specified for [replies](#reply-carries) and [returns](#retained-history-on-return).
Check message IDs, revisions, digest, expiry and exact addresses. A claimed hop,
`reply_to` string or role alone proves nothing.

- **Collect an admitted reply.** A reply to a transferred copy addresses
  P as its sender. If admitted while P's broker was ready, it stays unread
  on P until collected. For a reply from S, verify authenticated authorship
  by S and the stored reply link to the exact copy delivered to S under H.
  Only that reply may repeat S as original sender on the final P to S hop.
  Consume the exception once per reply ID. Arbitrary S-authored mail still
  reports `blocked` with `message-forward-loop`. Never collect a reply to an
  already collected reply under the exception.
- **Return a delivered copy.** Only the exact unread S copy proven by H
  can return to P. For an [already forwarded copy](#retained-history-on-return)
  P's hop need not be the last one.
  Verify the original P transfer and S receipt, including for collected
  replies. Record one terminal return against that forward effect. Preserve
  the original chain and record the return separately from ordinary hops,
  so even an eighth-hop copy can return without granting a ninth forward.
  The return is never itself a forward receipt eligible for another return.

Bind the exception to the persisted effect on both sides. Validate that
evidence on later reads and resume carries. Reject any additional repeated
participant, forged evidence or attempt to bounce a returned row under a
different key or H. Preserve the ordinary eight-hop limit. Keep the evidence needed
to validate retained messages for their lifetime, even after P deletion.

Neither a terminal return nor a collected reply can be forwarded onward
as ordinary mail, even under another H. The sole inter-session leg still
allowed for a collected reply is its verified return under this H. Have
the holder handle these rows before stopping if they would otherwise need
onward transfer. Block an attempted onward transfer with
`message-forward-invalid`, retain the unread row and follow the
[blocked mail rules](#carries-and-blocked-mail). Never strip history or
invent a forward receipt. Verified same-session carries preserve the
exception evidence and spent state.

After broker retirement, ordinary send refuses with `coordination-unavailable` and stores
nothing. A remote sender checks delivery for the refusal. Send a new message
to `forwarding.original_sender` instead. Never open a stopped inbox for
admission. `complete` says nothing about refused sends.

### Reply carries

The relay requires a committed ordinary forward under H. Match
`reply_copy_id` exactly to its copy ID and require a recorded successful
launch of S no earlier than the recipient launch in the receipt.
A carry updates the recipient launch and revision in place. It preserves
the ID. The relay never receives the original copy's carries with a reply.

On destination `prepare` S's host matches `forward_receipt` to local
admission for that effect. Verify every carry from the receipt's launch
to the launch that wrote the reply. Refuse a missing, broken or forged
link before storage. Keep body-free evidence for each copy even after
reading and compaction. Each broker replacement overwrites the broker's
own resume link, so that link alone cannot prove the chain.

### Retained history on return

Only when the relay's own journal marks the committed forward
`already_forwarded` may a return use this rule. Keep the retained
envelope history unchanged. One hop must name P as forwarder and the
forward effect's source message ID. Other hops may follow, including
through a third session. The last hop ends at S. Its `recipient_transfers`
contain the carries before H followed by exactly the carries under H,
starting the latter at the launch in the receipt.

Hops and carries before H rest on the word of S's host. Require the
recorded original ID, body digest and expiry. Only the exact unread
copy in the receipt can return, once and only to P, which already held
the message. A handled copy stays handled. Check the whole chain and
keep the ordinary hop and carry limits. Apply the strict forward proof
to every other copy.

## Rollback before deletion

Decide whether to roll back before resuming a stopped S. If rollback
is likely, leave S stopped. Its last successful launch with current
stopped proof suffices only with proved broker revocation. If a crash
skipped revocation, the operator can use `broker retire-stopped` in the
same boot. After a reboot with revocation unproved, S must launch and
stop again. After any failed step on S, including `failed-record-only`,
rollback requires a successful launch of that same S followed by
another verified stop. If P fails to
resume during rollback, repair and resume the same P to readiness.
In either case, if the required launch is impossible, H stays open.
Retain both sessions, mail, the journal and all fences.

**Resuming P under H prevents another forward final pass**, even if P
stops again. Keep P. Roll back with stopped S and resumed P to release
the pair. A new handover can start after the close
is confirmed. Rollback is not available yet. Until it ships, or if S
cannot make a required launch, keep H open and retain both sessions.

If S cannot launch again, the authorized operator can
[reactivate the predecessor without rollback](../runbooks/session-lifecycle.md#reactivate-the-predecessor-without-rollback)
once the failed step is settled, S is proved stopped and conflicting
effects are reconciled.
The pair reservation excludes another handover but permits this native
resume of P. No unresolved effect fence may be bypassed. Only the
operator keeps S stopped while P is active. There is no new native
guard against a manual resume of S. No mail or children return by this
procedure. Automatic recovery stays off for both while H remains open.

1. Have S handle blocked mail, then stop S with existing authority.
   Drain or durably exclude pending forward attempts. Once S has stopped,
   recovery only reads prior decisions
   and settles or excludes those effects. Never initiate delivery to stopped S.
   Resume P under its original ID, machine and full
   creation time with a new incarnation. Verify native resume continuity
   and broker readiness. On interruption observe both exact sessions first.
   Reuse the verified resume, never recreate P under the old ID.
2. Apply one logical `--rollback` transfer under H with S as A and resumed
   P as B. Verify [both chains](#endpoint-resumes) from H's original
   identities, with at least one successful resume of P. Atomically bind
   the reverse pair and close forward admission when the first applied
   reverse effect commits.
   A preview cannot consume the right to return. Refuse a different pair,
   a deleted or recreated P, an unproved resume or a new H for this reversal.
3. Return unread transferred copies under the one-use rule. Also transfer
   unexpired unread mail first addressed to S, using ordinary transfer
   eligibility and the same deduplication. Leave handled copies handled.
   Never resurrect P's settled original. Retry the same K after interruption
   or uncertainty. While H remains open a fresh rollback K resumes the same
   reverse ledger, including new admissions, without another reversal.

   If P restarts before completion, reconcile old attempts, verify the
   extended P chain and readiness, and use a fresh K with stopped S and
   the new P. Advance the reverse pair once under the same fence, even
   if the next effect is a child change. Resume only outstanding work.
   Match returned copies through their carries and keep settled children
   and spent returns closed. Apply the same rule to a verified restart
   of S after stopping it again.
4. Return only children whose forward receipt names this H and whose current
   direct parent is still S at the recorded post-change revision. Use
   `--rollback` with the observed child runtime, that revision and a fresh
   K per child. Ignore unrelated S children. A child moved away and back
   cannot be reclaimed using the old receipt. Inspect any divergence before
   continuing. An interrupted forward move leaves untouched P children in
   place. While H is open replay the reverse transfer to refresh counts
   and the outstanding return set. Finish when `complete` is true and that set is empty.

### Rollback scan

Scan the full participant set. Each host lists every direct child of S
in `children`. Count even unrelated children toward 1,024 across all
participants. Excess gives `incomplete-scan` until the operator reduces
the count. In each rollback reply with `scan_complete` also require
`settled_children`, an array that may be empty. Omit it outside a scan
and in the forward direction.

Match a child by machine, ID and full creation time. Its incarnation
may have advanced. If H moved it forward more than once, compare with
the committed forward receipt with the highest parent revision. Each
settled entry has exactly `effect_id` from that forward, `child` (full
Identity), `state` and `parent_revision`. Give at most one per child.
Keep the new parent only in the host's audit.

| Proof on the child's host | `state` | `child` and `parent_revision` |
| --- | --- | --- |
| S is no longer the direct parent and the revision is higher | `moved` | Current values |
| Durable proof of deletion of this exact child | `deleted` | Last values before deletion. Revision at least that of the receipt |

For a child with a committed effect under an open H retain deletion
proof as for P, including the last revision. Deletion before this proof
is implemented leaves no proof and blocks rollback. Omit a child from
`settled_children` on missing or conflicting proof, including a different parent at the same revision.
A child moved away and back appears only in `children` with its higher
revision. Never include a child with a committed reverse effect in
`settled_children`, even after another move or deletion. Recover a lost
reverse reply with `inspect` first.

The relay accounts for every forward receipt through a reverse receipt,
`children` or `settled_children`. Apply the following rules.

| Evidence | Result |
| --- | --- |
| Committed reverse receipt | Returned. Never reclaim it |
| S is still the parent at the recorded revision | Outstanding. Include in the client's `children` |
| Valid later revision with any parent, even S again | Settled as diverged. Do not return or list it |
| Proved deletion at the same or a higher revision | Settled as deleted. Do not list it |
| Missing or conflicting evidence | Block with `missing-evidence` naming the child's host |

Block if a receipt is unaccounted for, a child appears twice or in both
arrays, an effect is unknown or belongs to another child or host, a
revision is lower than recorded, or `moved` has equal revision. A missing
record is no proof. There is no override. Keep H open on failure.

Allow 1,281 `settled_children` per host reply independently of the 1,024
direct children. The 1 MiB response limit covers both arrays together.
Exceeding either host bound gives `incomplete-scan` on that host.
Use only outstanding returns for `complete`. Never expose unrelated
children in client data, details or messages. Both host and relay audit
each divergence or deletion. The operator compares these records with
forward receipts before finishing. Retain spent markers across caller
rotation and mailbox cleanup. A retry creates no second copy and changes no revision.

## Refusals and audit

Authenticate before revealing endpoint or journal information. Check current
designation, owner and request binding. For [replay after close](#replay-after-close)
use the journal rules. For admission check required machines, stage,
current roles, stopped and ready evidence, then operation preconditions.
After deletion use [proof of deletion](#proof-of-deletion) for P. A request
refusal authorizes no new mailbox, outbox or lineage effect. Uncertain
prior effects require readback. Return the following HTTP status and
CLI exit for the managed forms. The [202 retry](#deadlines-and-limits)
is an interim result outside this refusal table.

| HTTP / exit | Code | Condition |
| --- | --- | --- |
| 400 / 64 | `handover-invalid` | Bad media, shape, ID, option combination or identical endpoints |
| 400 / 64 | `lineage-invalid`, `role-requires-root`, `lineage-depth-exceeded` | Native placement, cycle, root or depth failure. Use `role-requires-root` for a [parented endpoint](#endpoint-parents) |
| 413 / 64 | `handover-invalid` | Request body exceeds its byte limit |
| 431 / 64 | `handover-invalid` | Encoded caller or binding header exceeds its limit |
| 401 / 65 | `coordination-unauthorized` | Missing, invalid, delegated or stale session capability |
| 403 / 65 | `coordinator-not-current` | Designation differs, including an old incarnation |
| 403 / 65 | `handover-owner-mismatch` | Incorrect machine, ingress binding, grant or owner |
| 403 / 65 | `handover-role-invalid` | Either endpoint lacks the required role |
| 403 / 65 | `lineage-set-parent-forbidden` | Child outside the permitted direct relationship |
| 403 / 65 | `handover-rollback-forbidden` | No matching H, deleted predecessor, invalid return or repeat reversal |
| 403 / 65 | `handover-lifecycle-denied` | Lifecycle authority denied the write |
| 409 / 65 | `session-incarnation-conflict` | Stale identity, runtime or generation, invalid P or S chain, failed endpoint or replacement outside the permitted direction |
| 409 / 65 | `session-state-mismatch` | Running or working source |
| 409 / 65 | `lineage-revision-conflict` | Stale N, including a return after another change |
| 409 / 65 | `handover-binding-conflict` | Key reuse with changed inputs or conflicting pair |
| 409 / 65 | `handover-order-invalid` | Phase prerequisite missing, endpoint automation enabled or in flight, or forward admission closed |
| 409 / 75 | `lifecycle-changed` | Evidence or policy changed on `observe` or `prepare` |
| 409 / 75 | `session-termination-in-progress` | Interrupted termination |
| 409 / 75 | `handover-reconcile-required` | Unresolved effect, conflicting reservation or deletion of P after rollback began |
| 503 / 69 | `coordinator-record-missing`, `coordinator-record-invalid` | Absent file, or unreadable, unsafe or malformed file respectively |
| 503 / 69 | `session-status-unknown`, `coordination-unavailable` | Unverifiable stop or unavailable destination broker respectively |
| 503 / 69 | `handover-evidence-unavailable` | Starting endpoint failure (`endpoint-unsettled`), required peer, stage, coverage, scan, policy, audit or transport failure, or unavailable native resume proof under H (including pending recovery, `missing-evidence`). Use the [typed details](#responses) |
| 503 / 69 | `handover-rollback-unavailable` | Installation lacks reverse support |

Before H is bound, use `handover-evidence-unavailable` with cause
`endpoint-unsettled` for a missing or mismatched broker entry, unproved
P revocation or an earlier resume whose settlement cannot be proved.
A stale request against the record remains `session-incarnation-conflict`.
Only after the [disclosure checks](#responses), render fixed local guidance
in HTTP, CLI JSON and text. Match the code, cause and exact message from
the bound owning daemon, including when both endpoints share a host.
For P say “Resolve any pending resume. Resume the predecessor successfully
and stop it again.” For S say “Resolve any pending resume and verify the
successor is running with a matching ready broker.”

For an authorized caller with a verified failed S tip, include this
guidance in the `session-incarnation-conflict` message in HTTP, JSON
and text. “Rollback requires the same successor to launch and stop again.
If it cannot start, see ‘Reactivate the predecessor without rollback’
in the session lifecycle runbook.” Keep pending recovery distinct.

For an authorized caller when native launch proof is lost, return
`handover-evidence-unavailable` with cause `missing-evidence` and this
message in HTTP, JSON and text. “Launch evidence is missing. Both
sessions remain locked. Nothing was deleted. Manual reactivation is
unavailable.” For these two diagnostics match the exact fixed message
and code from the authenticated owning daemon under the operation binding.
Render the corresponding local text only after the disclosure checks.
Never pass through arbitrary peer text or treat a message as proof.

Use the [row codes and states](#mail-receipts) for a partial batch.
Use `already-forwarded` for a verified [existing copy](#already-forwarded-copies) and null for ordinary
eligibility, queueing and delivery. For uncertain transport set both
`state` and `reason` to `delivery-unknown`. Never treat uncertainty as proof of non-delivery.

Record time, authenticated caller, endpoints, H, K, operation, direction,
child and revision when applicable, result and typed reason for every
attempt, denial, replay and settlement. Use null for unverified identities.
Record the verified machine and cause for evidence failures, coverage
revision for scans and proven incarnation transitions, including failed
launches. On the owning daemon audit each failed outcome, the exact
launch proved stopped or never launched, broker revocation or unchanged
broker and absence of carry as applicable, and the record read back
(identity and generation only). Record per-row IDs
and outcomes privately. Persist audit intent before
mutation and finish it from the committed result on recovery. Never log
message bodies, credentials, capability paths or raw peer diagnostics.

Keep one private audit per H, up to 256 documents. A preview creates
no document. A refusal before binding leaves no document for a new H.
Discard only the refusing call's intent when publication is ruled out.
Keep an uncertain intent until authenticated `inspect` confirms the
result or rules out publication. Serialize this readback with mutations
so it cannot discard a live writer's intent.

Reserve settlement space before binding independently for each direction.
Retain mutation intents, decisions,
settlements, replay evidence, completion scans, incarnation transitions
and failed launches until archival. For each direction allow 1,281
preparation records, 1,281 decision records and 1,281 scan records at
80 KiB each. Reserve one decision record per admitted effect, including
a prepared effect in a full direction. An abort before the commit
decision uses only the abort's decision record. Include these allowances,
[close capacity](#local-participant-storage), outstanding active
reservations and atomic replacement space in the admission check.

Retain only successful applied scans in the private audit. Keep the first
result and up to 16 repeats of the same scan effect in its 80 KiB record.
Append the time, nonce, evidence digest and child count in order. The
last result supplies the current count for that scan. After consuming
the nonce and before reading children, refuse a further repeat with
`handover-evidence-unavailable`, cause `limit-exceeded`, and the message
“Scan repeat limit reached. Use a new effect ID.” Leave earlier results
intact. A new scan effect, decisions and inspection remain available
within their respective limits.

Only finished attempts and denials that changed nothing may rotate.
Record the number dropped and the first and last times by operation and
reason. Isolate unverified ingress in a bounded log with null identities.
Neither that log nor rotation may consume settlement capacity or prevent
readback and recovery. Keep consumed nonces separately through expiry
across restarts. Refuse a full nonce store without evicting a live nonce.

## Deployment and implementation acceptance

Managed handover is off by default. Absence of the designation disables
all managed previews and writes. Existing operator permissions remain in
force. Outstanding reservations still [block conflicting writes](#mutation-and-recovery).

1. With the designation absent, configure and verify participant coverage.
   Deploy the scoped relay routes and participating daemons. Ordinary mail
   relay and succession-stop support alone are insufficient. Excluded
   machines need no handover deployment or stage probe.
2. Verify that the authority and declared participants support the same
   contract and stage (`forward` or `reversible`) at activation. Both stages
   require evidence for both endpoints, failed-launch recovery, persistent
   reservations and decisions, and the onward transfer restrictions. Verify
   that the authority's journal is backed up and test recovery through
   the last decision before activation. Maintain that backup throughout
   operation. Verify the operator deletion procedure before use. Install
   the designation last. Only unanimous activation at `reversible` yields
   `rollback_available: true`. This promises support, never future uptime.
3. At runtime compare authenticated `handover_stage` values with the
   activated authority stage only for the machines required by the current
   effect or scan. A mismatch blocks that step. Never downgrade or invoke
   an operator route. A failed scan cannot undo an earlier mail effect.
4. To upgrade or change membership, revoke first, reconcile work and
   repeat activation. Retain H, placement history, decisions, both resume
   chains and return evidence. Revocation alone never removes a participant.

### Implementation split

The companion relay enforces the deadlines and size limits and owns
participant coverage, scoped stage checks, third-host caller proof,
policy comparison, scan aggregation, safe errors,
validation of both resume chains, all four outcomes and carries, and durable
decision recovery. The companion relay PR defines the placement record
format, file protection and revision rules under its own security review.
Enforce placement before permitting an exclusion.

Part 1 A provides native launch evidence and settlement. B provides
coordinator proof, [starting endpoint checks](#starting-endpoints),
[root checks and fences](#endpoint-parents), participant storage and
private evidence routes. Only fixtures install the participant router.
The released daemon exposes no managed handover route. A designation
alone cannot activate one. The participant refuses deletion of either
reserved endpoint. It cannot yet commit a mail row or a child write.

Part 1 A covers same-boot macOS replacement when R differs from B
after `failed-restored`, `failed-record-only` or both. Capture B's exact native
identity and matching record before overwriting either, including for
each new broker. Verify the intervening steps and R independently.
Use B's retained evidence for the broker match and heartbeat expiry.
Repeat all native stop, process group, capability removal and heartbeat
checks at replacement. Refuse unverifiable evidence as before.

The following work remains. The daemon and relay must agree on these
shapes before activation.

- **Part 1 C** enables forward access, CLI and runbook. Preserve the
  opening control and late-error recovery. Add native row settlement,
  quota reservation, reply collection and carry proof, onward restrictions,
  the existing-copy time check inside and outside H, parent decisions,
  typed HTTP mappings and the fixed failed S message. Verify installation,
  owner and stage. Require at least the first release with all of B on
  every participant. Forbid downgrade below it with open pairs. Reconcile
  first. Resolve or document retry of a read during publication, document
  recovery for unknown ownership and define archival including aborts of
  unknown pairs.
- **Part 1 C** also adds guarded P deletion, proof, the reverse-effect
  guard, close capacity and `predecessor-deleted` with journal replay.
  Specify the storage layout and fixed limit for aborted closes in C.
  The deletion close may follow C directly but must ship before S can
  take part in a second handover.
- **Part 2** checks both roots, verified tips and S revocation. Enable
  reversal, including after either endpoint resumes. Add returns with
  retained history, reverse parent changes, child deletion proof, rollback
  scans, `rollback-complete` and its journal answers. Document comparison
  of settled children with forward receipts before finishing.

The forward implementation must persist return evidence from its first
write. Until reversal ships, return `rollback_available: false`, refuse
`--rollback` with `handover-rollback-unavailable` and warn in help and
the runbook that **mail cannot be returned**. Keep deployments requiring
reversibility on hold. Security review is required for the specification
before implementation and for each implementation change.

### Cross-machine acceptance

Use only disposable sessions and a dedicated test relay isolated from
production. Never send test traffic through the production relay. Provision
the relay for the test window with its own storage, test credentials,
protected routes and one test owner. Declare participants and exact
session grants, install the test designation and configure lifecycle
authority evidence for managed participants. Exercise enforcement on and off.

- Before testing handover, require a relay build with the same-session
  resume carry fix. Forward a message to P, resume P with that copy
  unread and verify a fresh remote S is ready. Stop P and transfer the
  copy to S. Verify the relay accepts the earlier hop's `controller == from`
  with the exact prior incarnation and the destination records one copy.
  Keep the new hop's `recipient_transfers` empty.
- Use two daemon hosts. Put P and a child on the first, S and another
  child on the second. Run with C on each host in turn. Add a third
  daemon host for C to verify that neither endpoint must be local.
  The relay can run separately on one test host.
- Use matching handover v1 daemon and relay builds. Record their exact
  revisions. Check disabled and mixed-stage refusal, then run `forward`
  on all peers. Upgrade the same test installation to `reversible`
  with its journal intact and return mail moved under `forward`.
- Leave an unrelated inventory machine offline or on a different stage.
  Verify zero calls to it. Then disconnect a child-only participant after
  activation. Deliver mail and move another known child. Check that
  discovery and completion identify the missing host, retain P and
  recover on retry without a second delivery.
- Reserve about four hours for the two-host forward run and six to eight
  hours for rollback, retries and coordinator rotation. Schedule the
  third-host placement separately.

### Implementation checks

Capture failing-first coordinator and reverse-transfer assertions before
production edits. Exercise real HTTP with C on either endpoint and a third
host. Test enforcement on and off, mixed classification, revocation during
retry, stale evidence, blocked rows, admitted and refused replies, lost
responses, terminal compaction and interruptions after each durable step.
Verify a refusal leaves domain state unchanged. Each new delivery creates
one readable copy. A handled copy stays handled. Each committed parent
change advances the revision once. Keep operator permissions and ordinary
loop checks intact.

- Delay each relay step on both routes. Retry 202 and lost responses
  with the same K and check one effect. Test each size limit at and just
  above the bound, including a truncated response and aggregate overflow.
- Run the authority as a non-root reader with a read-only directory mount.
  Replace and unlink the designation on the host. Verify the next request
  observes each change without restarting the service.
- Race enrollment, restore and an outside child against a scan. Reject
  missing coverage, skipped records and attempts to shrink H. Exercise
  failed scans before and after delivery in both directions. Restore a
  remote child after completion and verify the operator's fresh final pass
  finds it. Demonstrate the post-scan race with the local child check.
  Keep P on uncertainty and verify the native unread guard independently.
- Require a journal backup and test its recovery before activation.
  Lose the authority after prepare. Check conflicting native resume, delete
  and role writes refuse across restart and revocation. A stale journal
  cannot release the reservation. Recover the exact decision once.
- Set `coordinator_requires_root` to false. Refuse S parented to P and
  remote S parented to P's child D before binding, even with no mail.
  Check `role-requires-root`, no fence and ordinary P recovery. Race
  parent writes, import, restore and resume against the reservation.
  Inject a parent after binding in each direction, including P under a
  returning child. Verify the named refusal, pending step and unchanged
  receipts. Clear the parent as operator and continue that step once.
- Before H, restore record X(N) with revoked broker and carried unread
  mail at Y(N+1). Then test kept record Y(N+1) with broker and mail at
  X(N). In both cases require `endpoint-unsettled` for P on preview and
  first apply. Verify no binding, fence, mail, outbox or lineage change.
  Repeat without mail, with a missing or unrevoked broker and with an
  unsettled resume despite matching entries. Resume the same P successfully,
  stop it cleanly and accept its new identity with fresh request keys.
- Repeat both mismatches on S and test a ready broker before launch
  settlement. Change only the generation between observe and prepare.
  Refuse without effects. Before first rollback withhold S revocation
  or mismatch either registry tip. Leave the reversal unused and the
  recorded direction unchanged until both proofs pass.
- On both endpoints race automatic recovery with first apply and restart
  the daemon with H open. Verify quota auto-resume, boot recovery and
  automated account changes cannot replace either launch, even after
  forward completion. Roll back from stopped S with proved revocation
  without relaunching it.
- Check HTTP, CLI JSON and text for the configured machine and each typed
  cause. Withhold details from former callers and foreign owners. Inject
  peer diagnostics and verify they reach neither responses nor audit.
- Omit C's runtime proof on a third host, change a role during prepare,
  mix enforcement settings and change policy during the second `prepare`.
  Verify refusal before the decision, including for retries and queued work.
- Resume S before final delivery, before reversal and during rollback.
  Reconcile lost receipts, verify one return after repeated carries across
  hosts and reject missing links, forged controllers and recreated sessions.
  Exercise both directions of ordinary endpoint mail through handling or
  expiry and check the audit distinguishes both from delivery.
- For both S and P inject every [resume exit](#resume-exits),
  with and without mail. Crash or lose the reply at each write boundary.
  Verify both identities, generations, actual carries and exactly one
  settlement, including no step when both positions are unchanged.
  Check observe and prepare reject gaps, false restorations, forged
  launch states, spurious carries and failed endpoints.
- For each endpoint refuse admission without independent launch evidence.
  Fail provider setup after its early write, activation and preparation.
  Inject a failed identity write and failed shutdown as in
  `resume_retains_new_generation_when_identity_persistence_and_shutdown_fail`.
  Verify a kept unspawned Y can pass the native stopped check and retry.
  Interrupt spawn on both sides of the fence. Recover an exact live Y or
  its retained identity. With neither proof, keep both sessions fenced
  until the [boot ID rule](#boot-id-rule) applies. Check that an equal,
  missing or malformed boot ID keeps them fenced. Check the
  locked-session and no-deletion message on every surface. Finish interrupted termination before preview.
- On S and P keep Y before replacement, then fail again with B unchanged.
  Verify no carry until actual replacement from B and no skipped record
  generation. Follow `failed-restored` with `failed-record-only` at equal
  generations but different IDs. Test record-only failures before and
  after `failed-kept`. Repeat on same-boot macOS. Withhold B's matching
  identity proof and expect `coordination-runtime-unverified`.
- For each endpoint keep Y after replacement if cleanup returns early or restore fails.
  Withhold stop, revocation and record proof in turn. Block replacement
  until recovery, then require `failed-kept` and a fresh Z at N+2.
  Restore X instead and require `failed-restored` and a fresh Z at N+1,
  including on same-boot macOS in Part 1. Remove Y's identity proof there
  and expect `coordination-runtime-unverified`. Verify both carry links,
  one readable copy and exactly one return per eligible unread copy.
- Recover a running Y on S and P. Accept `resumed` only with verified
  launch success. Leave a live failed launch pending until stopped and
  revoked, then verify readback. Reject delayed restores and equal
  record generations after success or retention. After any failed step on S,
  verify rollback waits for a successful launch and a new stop. For P
  require a successful ready launch. Keep H fenced if either cannot start.
- For each failed S outcome check the runbook hint and rehearse manual
  reactivation with S unable to start. Verify P alone is active, H stays
  open and mail and children stay put. Withhold Y's required launch
  proof or leave a conflicting effect undecided and verify the procedure
  stops before launching P. After reboot or a quota stop, require manual
  recovery of P with S still stopped.
- Restart P after returning one copy and one child with more outstanding.
  Lose a response and retry with the verified new P under H. Check both
  observe and prepare reject broken chains. Verify one reverse ledger,
  no duplicated mail or revision increments and no reopened returns.
- Try to forward a returned copy and a collected reply to a third session,
  including after a carry. Preserve both unread rows and allow only the
  reply's one verified return under its original H.

#### Part 1 C checks

- Commit a control, then move a row under the same K. Abort a control,
  verify no reservation and open with a new effect ID. Read back a
  commit followed by a late 403 as `committed`.
- Exercise each [row refusal](#mail-receipts) on `prepare`. Fill the
  mailbox after preparation and verify commit still succeeds. Check
  `forward_receipt` placement by kind and shared-host evidence without
  the body. Lose the commit reply and inspect the identical receipt.
  Expect none for a control.
- Across hosts test a marked match, an already read copy and a miss.
  In one registry test a match, a copy handled by an earlier launch,
  an unmarked new forward on a miss and cleanup before commit. Recreate
  S with a handled copy under the old ID. Require new delivery inside
  and outside H. Carry unread mail within S and check the receipt names
  the selected launch with the original copy ID and time.
- Collect replies from S's first launch and after one and several
  carries. Reject a broken link and a launch that never held the copy.
  Compact the original copy before collection and verify its evidence.
- On the second `prepare` change policy or runtime, deny approval or
  leave less than 15 seconds on it. Refuse and release on abort. After
  the commit decision change policy or stop the new parent. Require
  successful commit in each case. Never overwrite a child changed
  behind the fence. Correct bad `runtimes` and commit once.
  Inspect saved `lineage` after a later change. Check HTTP mappings for
  `lineage-invalid`, `lineage-depth-exceeded` and `handover-lifecycle-denied`.
- Return all second-round `prepared` replies in time. Then delay the
  relay past 15 seconds from the first send. Verify it records no
  decision and repeats the whole round or aborts. Check that the
  child's host writes nothing for the late round.
- Repeat the delay and let the approval expire during it. Verify the
  repeated round is refused.
- Record the commit decision in time. Let the approval expire before
  `commit` reaches the child's host. Verify the write finishes.
- Resume P and stop it again. Refuse a forward transfer, parent change
  and final pass. Repeat after a failed attempt on P.
- Match the exact failed S message. Withhold it on pending recovery.
  After forward completion allow guarded deletion of P. Refuse deletion
  of S, deletion during an undecided effect and every deletion of P
  with a stored committed reverse effect. Check the code and guidance.
- Crash at every deletion boundary. Recover P or readable proof.
  Require proof and the complete chain on `final` with no resume and
  with each last outcome. Include C or S colocated with P. Block pending
  recovery, missing record alone, missing proof or chain and a wrong
  tip. Reject a wrong incarnation or recreated P. Ignore its mail.
  Refuse non-final forward work, parent changes and rollback on the
  proof. Check `predecessor_deleted` is absent elsewhere.
- Fill both directions. Close at the storage limit even after repeated
  aborts. Reject late and repeated aborted closes. Admit S as a new P
  only after every host confirms commit.

#### Part 2 checks

- Lose S revocation in a crash. Test `broker retire-stopped` in the
  same boot and require relaunch and stop after reboot. Exercise a
  lifecycle denial on P's host as new parent. Start a real rollback
  and refuse even guarded deletion of P until release.
- Return an already forwarded unread copy once with carries before and
  under H, including through a third session. Refuse changed digest,
  expiry, original ID or source message, broken carries and second return.
- Exercise every [rollback scan](#rollback-scan) outcome. Move away,
  move away and back, delete at equal and higher revisions and move
  forward twice under H. Omit returned children even after later moves
  or deletion. Omit missing or conflicting proof and block completion.
  Test 1,281 settled entries alongside unrelated direct children, the
  direct child bound and a reply over 1 MiB.
- Interrupt and resume the close. Keep an offline host fenced. Allow
  a forward-only child host after divergence and after proved deletion.
  Refuse an undecided effect on the child host and a missing reverse
  pair commit at either endpoint. Check empty evidence on a host with
  a committed effect alone and 403 with neither identity nor effect.

#### Relay checks

- In Part 1 C reject an earlier receipt time. In Part 2 reject an earlier
  P hop time and require the relay's own marker for retained history.
  Accept the same second. Verify rollback filtering and reject missing,
  duplicate, overlapping, foreign or stale child evidence.
- For each close lose the answer, then replay without asking hosts for
  counts or a scan. Withhold journal answers before the decision. After
  it, answer with one host offline and keep its commit pending. Deny
  another or former C and changed inputs. Never mix results across keys.
- In Part 1 C test each `predecessor-deleted` [replay](#replay-after-close),
  recorded children and scan errors, an aborted close and a previously
  complete final K. Restart with 1,024 children in the journal.
- In Part 2 test each `rollback-complete` replay, including an earlier
  incomplete rollback, an earlier complete forward final K and parent
  changes in both directions.
