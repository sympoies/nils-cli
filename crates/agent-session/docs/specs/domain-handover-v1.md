# Domain handover v1

This is the implementation contract for [#5638](https://github.com/sympoies/nils-cli/issues/5638).
The commands below require implementation and security review. The current
operator commands and ordinary managed parent changes keep their own rules.
No handover request can start, stop, resume or delete a session, move a
provider conversation, read a mailbox or change the caller's permissions.

One handover binds a predecessor P and a distinct successor S. Both must
currently have `role` equal to `domain-coordinator`. This field can change.
Each owning daemon reads it under the session lock on every request,
including preview and replay. Fence role writes with the reservation and
recheck the role and display revision before each effect. A role grants
no caller authority. The current coordinator C uses its own capability.
P, S and C may share a machine or run on two or three machines. A child
can remain on any participating machine.

## Exclusions

Returning mail and children from a failed source that cannot launch again
is a known gap. It needs a separate security-reviewed design. The operator
can [reactivate P](../runbooks/session-lifecycle.md#reactivate-the-predecessor-without-rollback)
without completing rollback.

## Current coordinator

There is one authority per installation. In a federation it is the configured
relay, even for two local endpoints. On an isolated installation it is the
single daemon. A federated daemon never consults a local designation, even
during a relay outage. Select the authority at operator installation time.
Changing that topology requires quiescing requests and moving the durable
handover records before enabling the new authority.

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
  lifecycle actor. It also cannot verify a remote parent at commit or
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
late-mail pass after forward parent changes. It conflicts with `--rollback`.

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
| `complete` | True only for a finished forward final pass or rollback as defined below |
| `remaining_unread`, `other_incarnation_unread` | Current unexpired unread counts for A's named incarnation and all other incarnations of A respectively |
| `messages` | Array of transfer rows, oldest first |
| `children` | Full scan array of `child`, `runtime_generation` and `if_revision` objects, or null without a complete scan |
| `scan_error` | Null unless an applied transfer's separate completion check failed, then the safe `error` object above |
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
direct child of P, even if stopped or offline. On a standalone installation
the set contains only the local daemon. Neither C nor a request can select
the set. The authority records the set and its configuration revision
with H. Keep every member through rollback or guarded deletion, including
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
outside the set blocks completion. The operator must retain P. Report
`coverage-gap` and require enrollment and a new scan.
A known outside child cannot be moved until its host is enrolled.
Refuse an otherwise authorized request naming an unenrolled host with
`handover-evidence-unavailable` and `coverage-gap`.

### Evidence for one operation

For mail require the authority and the distinct hosts of C, P and S.
For a parent change add the named child's host and required lifecycle
evidence. Apply the same scope to preview, replay, queued work and reverse
effects. Check membership, owner, grants and stage for those hosts on each
request and again before each effect. Never use a scan as their proof.
Discovery and completion require live scans across the participant set,
including the fresh final pass before deletion. No step probes excluded
inventory machines for stage or liveness. If a fourth host holding a child
goes offline, P can still deliver to S and C can still move a child
on S's host. The fourth host must return before H can finish.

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
   `effect_id` (authority-issued UUIDv7 stable for one row, child or scan).
   For mail use the step-specific fields below. For parent commit include
   the verified endpoint `runtimes`. On `observe` and `prepare` include
   `predecessor_base` at P and `successor_base` at S, both on a shared host.
   These are H's original P and S Identities regardless of direction. Before
   binding use the requested forward identities. Require the corresponding
   [resume evidence](#endpoint-resumes) in both responses. Resolve targets
   from the authenticated participant set and request.

   Return the same HTTP envelope with `effect_id`, `nonce` and `state` (`observed`,
   `prepared`, `committed`, `aborted` or `absent`) in data. `inspect` reads the durable
   state. A missing entry cannot prove that a delayed prepare will never
   arrive. Persist an abort tombstone to exclude it.
4. Observation and preparation data include `handover_stage`, `runtimes`
   and `children`. Each runtime contains `identity`, positive
   `runtime_generation`, `role` (string or null), unsigned `display_revision`,
   `lifecycle_managed`, `stopped` and `ready`. The last three are booleans,
   with null management allowed only when enforcement is off. For parent
   operations include the daemon's boolean `lifecycle_enforced` in data.
   Include only locally owned runtimes. A committed parent or delivery
   also returns `lineage` or `receipt` respectively. Correlate every answer
   to the authenticated peer, nonce, exact operation and pending step.
5. Always send `observe` and, for a new effect, `prepare` to C's daemon,
   even when it owns no target. Use `caller` in the binding. Require C's
   exact entry in `runtimes` with current generation, `stopped: false`
   and `ready: true`.
   The origin binds its capability check to the caller and request digest,
   revalidates it and fences runtime replacement through the decision.
   If the origin can no longer verify the capability, pause queued work
   until C authenticates again. A stored digest alone is insufficient.
   The relay compares the returned identity to the authenticated origin
   and fresh designation. A missing, stale or mismatched proof cannot be
   replaced by the original header. Never forward C's capability.

On transfer observation the source also returns `messages` and both unread
counts in client format, plus `source_revision` on each internal row.
For each selected row, the relay supplies `source_message_id` and
`source_revision` on source prepare. Recheck the locked row, including
its exact recipient, state and expiry. For each child, verify ownership
before disclosing its identity. For a scan use a separate transfer effect
with `scan: true` in the internal body. Require each daemon's `children`
in client format and `scan_complete: true` from a complete locked read.
Outside a scan the internal `children` array is empty and conveys no
absence proof.

The source daemon calls the native `delete --if-stopped` verifier with its
own executable before admission and again before every delivery attempt
or parent effect. It checks the exact incarnation, termination state,
current and prior runtime identities and associated processes. A status
string, broker retirement or missing process alone cannot prove exit.
The destination daemon separately proves its exact current live runtime
and fresh ready broker. The origin revalidates C's runtime. On one host
the same proofs and journal rules apply without network credentials.

For the remote parent the child daemon requires the destination daemon's
prepared runtime evidence through the relay. The relay includes the exact
prepared `runtimes` from both endpoints in the child commit body. Match
machine ownership, ID, full creation time, incarnation, generation, role,
display revision, readiness and management against the prepared
operation. A lineage machine hint, a board row, a client-supplied
generation or a local namesake cannot authorize the write.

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
| Matching children per scan across all participants | 1024 |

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

Treat excess children, scan byte overflow including the aggregate result,
missing end of input or a truncated scan as `incomplete-scan` on the
responsible host (the authority for aggregate overflow). Apply the
[scan failure rules](#completion-and-missing-evidence).
For an oversized or lost response after a possible mutation, recover by
K as for a lost reply. Never infer non-delivery or send a partial payload.

### Mutation and recovery

Prepare under native gates. Record a durable reservation keyed by effect,
request digest and exact participant versions before releasing locks.
Conflicting resume, replacement, deletion, role, lineage or mail writes
must serialize with that reservation. Hold no local lock across network
I/O. Gather external evidence, recheck the authorization and reservations,
and resample under the owning locks before deciding. A changed observation
aborts preparation. The authority durably records one commit or abort
decision before informing participants. Reject conflicting decisions.

After a crash, inspect the same effect and recover that decision. A prepared
participant with no confirmed decision keeps the fence and requests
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
retrying. A stale backup or missing journal cannot establish that an
operation was undecided. If the decision history cannot be proved, keep
the reservation. There is no timeout, local override or forced release.

For a parent change the child daemon owns the write. Check direct parent
by `(session_id, session_created_at)` against A, independently of runtime
proof. Check CHILD, CT, CI, G and N before and under the lineage and sorted
record locks. Preserve [placement, root, depth and cycle checks](session-lineage-work-v2.md#changing-the-parent).
Write B's verified reference, increment N once and retain the result with
the effect. Preserve opener, starter, work, role, budget and immutable
Forge launch context. On retry verify committed readback before returning it.

For parent changes compare [lifecycle enforcement](lifecycle-decisions-v1.md#native-writes)
on the hosts of C, P, S and the named child. Missing policy evidence
refuses the write. Mixed settings refuse with `policy-mismatch` against
the first host differing from the child writer. Fence each policy and
resample it at commit. A change aborts with `lifecycle-changed`.

When all enforce, run native `Transfer` as C with K, child ID as `work_id`
and B as successor. Classify child and B independently on their owners.
Each owner must obtain its configured authority's approval for its managed
target. Check generation, source revisions, expiry and exact target binding
again at commit. Unknown classification or unavailable evidence refuses
the change. Only when all are off may the writer omit the lifecycle
authority exchange. Always enforce handover proof, native checks and replay.

## Order and retry

Persist H and each K before sending. Bind H on first forward apply to the
owner, participant set, exact P and S and their verified runtime generations.
Exclude concurrent handovers by machine, ID and full creation time across
all incarnations.
Keep this binding through forward completion. Release the pair on verified
P deletion or completed rollback while retaining the replay records.

Bind K to C, route and every request field. A preview observes only and grants no rights.
It reports eligible or blocked rows without queuing, consuming exceptions
or reserving the pair. Never use its K to apply. Retries with identical inputs
recover the same effects after fresh authorization. Different inputs under
one key conflict. A newly designated C uses fresh keys on the same H after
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

### Completion and missing evidence

Refresh counts on every transfer response, including replay. An ordinary
forward pass returns `children: null`, `scan_error: null` and `complete: false`.
A final or rollback preview scans without moving mail. A final or rollback
apply settles its mail batch independently, then checks completion. On
retry recover the batch by K and repeat the scan with fresh evidence.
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
skipped record, changed scope, missing proof or unreachable member leaves
H open. Keep P. Restore the identified host or correct coverage and retry.
Never turn a partial result into `[]` or reuse an earlier successful scan.

Finish only on an applied final or reverse pass with both unread counts
zero, no unresolved delivery, a complete scan and `children: []`. Only
then return `complete: true`. This covers admitted mail at that instant.
Repeat for later admissions. Keep P until rollback is no longer needed.

### Before deleting P

This is an operator precondition. Once rollback is no longer needed, pause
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
orphan when deletion ends rollback. Delete cannot enforce this precondition
and gains no new handover check or permission.

### Automatic recovery

Automatic resume must stay off for P and S until H closes on verified P
deletion or completed rollback. Forward completion alone does not release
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

### Endpoint resumes

Each owning daemon records every [native resume](coordination-mailbox-v1.md#same-session-resume-continuity)
that replaces a broker, even with no mail. On both `observe` and `prepare`
return `predecessor_resumes` at P and `successor_resumes` at S, both when
colocated. Each is an ordered array from the corresponding immutable base,
empty only for an unchanged endpoint. Each step contains `from` and `to`
Identities, positive unsigned 64-bit `from_generation` and `to_generation`,
and `outcome` (`resumed`, `failed-restored` or `failed-kept`). Only `failed-restored`
also contains `restored` with `identity` and `runtime_generation` for the
prior session record.

Persist the pending step, exact launch and prior record evidence and carry
history atomically with broker replacement. A failure before replacement
adds no step. If a save reports an error, inspect the committed registry
under lock. The heartbeat index can fail to publish after the registry
commits. Reconcile it against that registry before using the broker.

Under the owning locks serialize recovery with launch, cleanup and the
next replacement. Persist one outcome with its native proofs before
allowing another replacement. Fence late writes from the same attempt,
including a delayed restore. Retain the proofs across crashes.

- Attest `resumed` only on durable native success for the exact new
  launch Y. Require broker activation, release of the held runtime and,
  where required, successful bridge confirmation and record publication.
- For either failure prove that Y and all associated processes stopped
  and that Y's broker was revoked. Read back the session record. Attest
  `failed-restored` only for the saved pre-launch record X and
  `failed-kept` only for Y with its exact identity and generation.
  The daemon attests the kept record through `to` and `to_generation`.
  A stopped broker alone proves neither exit nor record contents.

#### Resume exits after broker replacement

Start with X at generation N. In the table X means X(N) and Y means
Y(N+1). The broker column identifies the registry entry even after
revocation. Mail means rows actually carried by the replacement.
Apply the failure proofs above to every failure row. Cleanup attempts
revocation, record, activity and artifact restoration in that order after
verified stop. An error in one does not skip the remaining attempts.

| Native exit or interruption | Record | Broker | Mail | Settlement |
| --- | --- | --- | --- | --- |
| Launch succeeds, even if checkpoint cleanup or startup projection fails | Y | Y | Y | `resumed` on durable success |
| Later readiness wait returns `resume-not-ready` (exit, timeout or probe error), or the reply is lost | Y | Y | Y | Preserve proved `resumed`. Recheck current state separately. Without proof, reconcile below |
| Provision reports an error after commit, or broker gate write or activation fails | Y | Y | Y | Enter cleanup. An early return skips restore and leaves Y pending |
| Runtime release or bridge wait, validation, process publication or record write fails | Y | Y | Y | Enter cleanup. An early return also skips restore and leaves Y pending |
| Either cleanup returns early on identity persistence, record write, termination or stop verification failure | Y | Y | Y | Recover stop and revocation, then `failed-kept` on Y readback |
| Cleanup succeeds, revocation and all restores succeed | X | Y | Y | `failed-restored` |
| Revocation fails or is unconfirmed, even if later restores run | X or Y | Y | Y | Pending until verified revocation, then `failed-restored` for X or `failed-kept` for Y |
| Record restore fails or its reply is lost | Y or X | Y | Y | `failed-kept` for Y, `failed-restored` for a committed X |
| Activity or startup artifact restore fails, or both fail | X or Y | Y | Y | Repair those separately. X gives `failed-restored`, Y gives `failed-kept` |
| Crash or lost reply between any two writes, including before outcome persistence | Y until X commits | Y | Y | Reuse a durable outcome, otherwise reconcile the pending step below |

For a pending step, check for durable success first. If Y is running,
verify the exact live runtime, fresh ready broker and all native launch
completion evidence before recording recovered success. Liveness alone
cannot settle the step. Never promote a known failed launch. If success
cannot be established, keep the step pending while the operator uses
existing authority to finish native recovery or stop Y. If Y has stopped
and the intact launch history shows an unfinished attempt, fence completion
and durably abandon it under the owning locks. For a failed or abandoned
launch, use Y's retained native evidence to recover revocation for that
exact Y even if X was restored. Apply the failure proofs to the actual
record. Never repeat a restore on a lost reply alone.

Missing or conflicting evidence keeps the step fenced. Return
`handover-evidence-unavailable` with cause `missing-evidence`. The operator
must restore access to the original durable evidence and retry native
reconciliation. If it cannot be verified, retain both sessions and H.
Never infer an outcome from a generation, an error code or a timeout.

#### Chain verification

The authority verifies the effect-bound daemon evidence on both calls.
Start with the base identity and generation as both broker and session
record. For each step require the exact preceding broker in `from` and
`from_generation`, native stopped proof for it, unchanged machine, ID and
full creation time, and a fresh launch ID. Require `to_generation` to be
exactly one above the **record** generation. Advance the broker to `to`.
On `resumed` or `failed-kept` advance the record too. On `failed-restored`
require `restored` to match the unchanged record exactly. After failed
Y(N+1), a fresh Z must follow Y at N+2 if Y was kept, or at N+1 only
if X(N) was restored. Verify each failure, including consecutive ones.
Never skip Y or accept equal generations after a kept or successful launch.

Both failures leave mail carried to Y on Y. The next native replacement
carries eligible unread rows from Y in place, retaining each actual carry,
copy ID, original receipt, expiry and revision history. Never recopy from
X, synthesize a direct X to Z carry or reset a transfer limit. Apply the
[carry checks](#carries-and-blocked-mail) at every step. Uncarried unread
rows remain attributed to their actual incarnation and count against
completion when that endpoint is the source.

Require H's recorded chain as an exact prefix and identical evidence on
observe and prepare for an effect. Reject gaps, forks, reused
launches, recreation and stale selectors. Both broker and record must end
at the requested current runtime and verified generation. A failed step
cannot be the endpoint. Require P unchanged and stopped and S ready for
forward work. Rollback requires stopped S and a successfully resumed,
ready P. An unavailable proof or pending outcome blocks advancement.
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

For each effect persist H, direction, exact endpoints, source message ID
and revision, original ID, body digest, expiry, destination copy ID and
admission receipt. Preserve the association for a verified already-forwarded
copy too. Index by source creation identity and message ID across retries,
keys and handovers. Preserve child before/after references and revisions
similarly. Keep body-free evidence independently of terminal row compaction
until P is deleted and every in-flight effect has settled. Never reuse a
spent return or allow delayed traffic to reopen a closed H.

Local copy, proof and source settlement share one registry commit. Remotely
the source prepares a stable copy ID and returns `delivery` to the relay
on prepare. The relay passes it only to the verified destination. It contains
`envelope` (the [stopped-source envelope](coordination-federation-v1.md#stopped-source-transfer)),
`source_message_id`, `source_revision`, `kind` (`ordinary`, `reply` or
`return`) and, for the latter two only, `forward_effect_id`. The relay
verifies the committed forward effect in its journal. Send the
verified `forward_effect_id` only with its exact receipt as `forward_receipt`
to the receiver. Check it there against local settlement or admission.

For `return` the envelope's `forwarding` retains the chain ending at S.
The authenticated delivery records the terminal S to P leg. For `reply`
append the verified collection hop and carry the admitted reply's original
`reply_to` separately as `reply_copy_id`. The delivered copy itself has
no reply link.

The receiver stores the copy and receipt together once.
On destination prepare include `delivery` in the body. Commit there first.
The source settles only against that exact persisted receipt, relayed as
`receipt` on source commit. A queued or uncertain row stays reserved and
unread. Prevent a resume carry from exposing an unsettled duplicate.

The ordinary [destination exclusion](coordination-federation-v1.md#destination-exclusion)
request requires a live sender. A stopped source cannot use it. Keep
the same exact receipt checks but use handover `inspect` and `abort`
under the original effect binding to prove delivery or durable exclusion.

On a lost response, inspect the destination by effect and copy ID. Settle
from matching proof or obtain durable exclusion of that attempt before
retrying a rejected row. Never mint a new copy for an uncertain result.
If proof is unavailable, retain both records and the reservation. Reconcile
in-flight forward attempts before permitting resume to expose mail or
starting the reverse direction. This rule also covers expiry during transit.

### Carries and blocked mail

At construction, relay and ingress validate the same
[recipient transfer chain](coordination-federation-v1.md#message-categories-and-recipient-forwarding).
Accept `controller == from` for an exact same-session resume carry even
when the hop forwarder runs elsewhere. Check machine, ID, incarnation
transition, copy ID, increasing revisions, time and the eight-transfer
bound. Carry history grants no authority. For H's copies link the original
receipt through every verified carry to the exact copy at reply time or
the current unread copy at return time. Record a return against the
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
only the following two proven repetitions. Verify the full preceding chain,
message IDs, revisions, digest, expiry and exact addresses. A claimed hop,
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
  can revisit P as the receiving session immediately before the handover.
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

## Rollback before deletion

Decide whether to roll back before resuming a stopped S. If rollback
is likely, leave S stopped. Its last successful launch with current
stopped proof suffices, even if it cannot start again. After a failed
replacement of S, whether restored or kept, rollback requires a successful
launch of that same S followed by another verified stop. If P fails to
resume during rollback, repair and resume the same P to readiness.
In either case, if the required launch is impossible, H stays open.
Retain both sessions, mail, the journal and all fences.

If S cannot launch again, the authorized operator can
[reactivate the predecessor without rollback](../runbooks/session-lifecycle.md#reactivate-the-predecessor-without-rollback)
once S is proved stopped and conflicting effects are reconciled.
The pair reservation excludes another handover but permits this native
resume of P. No unresolved effect fence may be bypassed. The operator
must keep S stopped while P is active. No mail or children return by
this procedure.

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
   the reverse pair and close forward admission at the first reverse apply.
   A preview cannot consume the right to return. Refuse a different pair,
   a deleted or recreated P, an unproved resume or a new H for this reversal.
3. Return unread transferred copies under the one-use rule. Also transfer
   unexpired unread mail first addressed to S, using ordinary transfer
   eligibility and the same deduplication. Leave handled copies handled.
   Never resurrect P's settled original. Retry the same K after interruption
   or uncertainty. A fresh K in rollback direction resumes the same reverse
   ledger, including any newly admitted rows, without another reversal.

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
   place. Replay the reverse transfer to refresh counts and the outstanding
   return set. Finish when `complete` is true and that set is empty.

For rollback scan the full participant set and reconcile every forward
child receipt. `children` lists only outstanding verified returns. An
unscannable participant or missing or conflicting evidence for a moved
child blocks completion. A second rollback attempt reads back settled
rows and child receipts. It creates no second copy and changes no revision.
Keep spent markers independent of caller rotation and ordinary mailbox retention.

## Refusals and audit

Authenticate before revealing endpoint or journal information. Check current
designation, owner, request binding, required machines, stage, current
roles, stopped and ready evidence, then operation preconditions. A request
refusal authorizes no new mailbox, outbox or lineage effect. Uncertain
prior effects require readback. Return the following HTTP status and
CLI exit for the managed forms. The [202 retry](#deadlines-and-limits)
is an interim result outside this refusal table.

| HTTP / exit | Code | Condition |
| --- | --- | --- |
| 400 / 64 | `handover-invalid` | Bad media, shape, ID, option combination or identical endpoints |
| 400 / 64 | `lineage-invalid`, `role-requires-root`, `lineage-depth-exceeded` | Native placement, cycle, root or depth failure |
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
| 409 / 75 | `lifecycle-changed` | Prepared evidence or policy changed before effect |
| 409 / 75 | `session-termination-in-progress` | Interrupted termination |
| 409 / 75 | `handover-reconcile-required` | Unresolved effect or conflicting reservation without a confirmed decision |
| 503 / 69 | `coordinator-record-missing`, `coordinator-record-invalid` | Absent file, or unreadable, unsafe or malformed file respectively |
| 503 / 69 | `session-status-unknown`, `coordination-unavailable` | Unverifiable stop or unavailable destination broker respectively |
| 503 / 69 | `handover-evidence-unavailable` | Required peer, stage, coverage, scan, policy, audit or transport failure, or unavailable native resume proof (including pending recovery, `missing-evidence`). Use the [typed details](#responses) |
| 503 / 69 | `handover-rollback-unavailable` | Installation lacks reverse support |

For an authorized caller with a verified failed S tip, include this
guidance in the `session-incarnation-conflict` message in HTTP, JSON
and text. “Rollback requires the same successor to launch and stop again.
If it cannot start, see ‘Reactivate the predecessor without rollback’
in the session lifecycle runbook.” Keep pending recovery distinct.

A batch reports per-row `message-forward-loop`, `message-forward-invalid`,
`message-forward-depth-exceeded` or `message-transfer-destination-conflict`
as `blocked`, `quota-exceeded` as `rejected` and uncertain transport as
`delivery-unknown`. Reuse `already-forwarded` for a retained equal copy.
Use a null reason for ordinary eligibility, queueing and delivery.
For uncertain rows set `reason` to `delivery-unknown`. Do not present
an uncertain attempt as a refusal proving no delivery.

Record time, authenticated caller, endpoints, H, K, operation, direction,
child and revision when applicable, result and typed reason for every
attempt, denial, replay and settlement. Use null for unverified identities.
Record the verified machine and cause for evidence failures, coverage
revision for scans and proven incarnation transitions, including failed
launches. On the owning daemon audit each failed outcome, the exact
launch proved stopped, broker revocation and the record read back
(identity and generation only). Record per-row IDs
and outcomes privately. Persist audit intent before
mutation and finish it from the committed result on recovery. Never log
message bodies, credentials, capability paths or raw peer diagnostics.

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
validation of both resume chains, all three outcomes and carries, and durable
decision recovery. The companion relay PR defines the placement record
format, file protection and revision rules under its own security review.
Enforce placement before permitting an exclusion.

Part 1 implements native evidence and reservations from the first write,
including conflicting command refusals, both endpoint histories and
failed-launch recovery. Ship these with forward delivery, reply collection,
onward restrictions, parent changes and the operator deletion procedure.

Part 1 also fixes same-boot macOS replacement after `failed-restored`.
Today the restored X record cannot match stopped broker Y, so retry
returns `coordination-runtime-unverified`. Retain Y's native runtime
identity and record evidence before restoring X. Verify the restoration
link to X and use the retained Y evidence for the exact broker match.
Repeat all native stop, process group, capability removal and heartbeat
checks at replacement. Refuse unverifiable evidence as before.

Part 2 enables the verified return and reverse child changes, including
advancing the reverse pair after either endpoint resumes. Both parts use
the same data and error shapes.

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
Verify refusal leaves domain state unchanged, every delivered item has one
readable copy, child revisions advance once per direction and ordinary
operator and forwarding behavior remains intact.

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
- On both endpoints race automatic recovery with first apply and restart
  the daemon with H open. Verify quota auto-resume, boot recovery and
  automated account changes cannot replace either launch, even after
  forward completion. Roll back from stopped S without relaunching it.
- Check HTTP, CLI JSON and text for the configured machine and each typed
  cause. Withhold details from former callers and foreign owners. Inject
  peer diagnostics and verify they reach neither responses nor audit.
- Omit C's runtime proof on a third host, change a role during prepare,
  mix enforcement settings and change policy during commit. Verify refusal
  without effects, including for retries and queued work.
- Resume S before final delivery, before reversal and during rollback.
  Reconcile lost receipts, verify one return after repeated carries across
  hosts and reject missing links, forged controllers and recreated sessions.
  Exercise both directions of ordinary endpoint mail through handling or
  expiry and check the audit distinguishes both from delivery.
- For both S and P inject every [resume exit](#resume-exits-after-broker-replacement),
  with and without mail. Crash or lose the reply at each write boundary.
  Verify both generations, actual carries and a single durable outcome
  on recovery. Repeat with consecutive failures. Check both observe and
  prepare reject skipped brokers, false restorations and failed endpoints.
- For each endpoint keep Y after cleanup returns early or restore fails.
  Withhold stop, revocation and record proof in turn. Block replacement
  until recovery, then require `failed-kept` and a fresh Z at N+2.
  Restore X instead and require `failed-restored` and a fresh Z at N+1,
  including on same-boot macOS in Part 1. Remove Y's identity proof there
  and expect `coordination-runtime-unverified`. Verify both carry links,
  one readable copy and exactly one return per eligible unread copy.
- Recover a running Y on S and P. Accept `resumed` only with verified
  launch success. Leave a live failed launch pending until stopped and
  revoked, then verify readback. Reject delayed restores and equal
  generations after success or retention. After either failure on S,
  verify rollback waits for a successful launch and a new stop. For P
  require a successful ready launch. Keep H fenced if either cannot start.
- For each failed S outcome check the runbook hint and rehearse manual
  reactivation with S unable to start. Verify P alone is active, H stays
  open and mail and children stay put. Withhold Y's stop proof or leave
  a conflicting effect undecided and verify the procedure stops before
  launching P.
- Restart P after returning one copy and one child with more outstanding.
  Lose a response and retry with the verified new P under H. Check both
  observe and prepare reject broken chains. Verify one reverse ledger,
  no duplicated mail or revision increments and no reopened returns.
- Try to forward a returned copy and a collected reply to a third session,
  including after a carry. Preserve both unread rows and allow only the
  reply's one verified return under its original H.
