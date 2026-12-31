# Domain handover v1

This is the implementation contract for [#5638](https://github.com/sympoies/nils-cli/issues/5638).
The commands below require implementation and security review. The current
operator commands and ordinary managed parent changes keep their own rules.
No handover request can start, stop, resume or delete a session, move a
provider conversation, read a mailbox or change the caller's permissions.

One handover binds a predecessor P and a distinct successor S. Each daemon
checks its own immutable `role` for exactly `domain-coordinator` at both
ends. The current coordinator C uses its own capability. P, S and C can
share a machine, occupy either pair of machines or run on three. A child
can remain on any participating machine.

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
and sync the directory. Unlink and sync to revoke. A resume changes the
incarnation. The old capability stays invalid. The resumed session needs both a new
capability and explicit replacement of the designation.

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
and B is resumed P. `--final` selects a fresh late-mail pass after forward
parent changes and is invalid with `--rollback`.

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

HTTP 200 returns `{"ok":true,"data":...}`. A refusal returns
`{"ok":false,"error":{"code":...,"message":...,"details":...}}`.
`message` is a safe diagnostic string. `details` is `{}` except for
`current_revision` on an authorized revision conflict. CLI JSON adds
`schema_version` of `cli.agent-session.message-transfer.v1` or
`cli.agent-session.lineage-set-parent.v1` to that envelope. Text renders the
same outcome and reason codes. Success exits 0, including partial transfer.

Both data objects echo the six common request members. Parent success adds
`session_id` (CHILD) and the committed [lineage](session-lineage-work-v2.md#lineage).
Transfer adds exactly the following fields.

| Member | Meaning |
| --- | --- |
| `applied`, `final` | Requested `apply` and `final` booleans |
| `complete` | Applied, both counts zero and no unresolved delivery in this direction |
| `remaining_unread`, `other_incarnation_unread` | Current unexpired unread counts for A's named incarnation and all other incarnations of A respectively |
| `messages` | Array of transfer rows, oldest first |
| `children` | Current array of objects with `child`, `runtime_generation` and `if_revision` as for parent change |
| `rollback_available` | Boolean indicating end-to-end support for reversal on this installation |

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
  "messages": [], "children": [], "rollback_available": true
}
```

## Federation and evidence

The relay owns the handover journal and routes each operation. Use the
[succession transport](console-succession-stop-v1.md#routes-and-media-type)
credential separation, configured protected peers and pinned routes. For
this protocol use POST, the client JSON rules and a 15-second timeout per
hop. The capability stays on C's host. No relay secret reaches a session.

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
   the verified endpoint `runtimes`. Resolve targets from the request and
   authenticated inventory. Return the same
   HTTP envelope with `effect_id`, `nonce` and `state` (`observed`,
   `prepared`, `committed`, `aborted` or `absent`) in data. `inspect` reads the durable
   state. A missing entry cannot prove that a delayed prepare will never
   arrive. Persist an abort tombstone to exclude it.
4. For observation and preparation include `runtimes` and `children` arrays
   in data. Each runtime contains `identity`, positive `runtime_generation`,
   `role` (string or null), `lifecycle_managed`, `stopped` and `ready`. The last three are
   booleans, with null management allowed only when enforcement is off.
   Include only locally owned participants. Obtain child rows in client
   format. A committed parent or delivery also returns `lineage` or
   `receipt` respectively. Correlate every response to the authenticated
   peer, nonce, exact operation and pending step. Discard stale answers.

On transfer observation the source also returns `messages` and both unread
counts in client format, plus `source_revision` on each internal row.
For each selected row, the relay supplies `source_message_id` and
`source_revision` on source prepare. Recheck the locked row, including
its exact recipient, state and expiry. For each child, verify ownership
before disclosing its identity. Never return a partial inventory as empty.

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
readiness and management against the prepared operation. A lineage machine
hint, a board row, a client-supplied generation or a local namesake cannot
authorize the write.

### Mutation and recovery

Prepare under native gates. Record a durable reservation keyed by effect,
request digest and exact participant versions before releasing locks.
Conflicting resume, replacement, deletion, lineage writes or mail changes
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

For a parent change the child daemon owns the write. Check direct parent
by `(session_id, session_created_at)` against A, independently of runtime
proof. Check CHILD, CT, CI, G and N before and under the lineage and sorted
record locks. Preserve [placement, root, depth and cycle checks](session-lineage-work-v2.md#changing-the-parent).
Write B's verified reference, increment N once and retain the result with
the effect. Preserve opener, starter, work, role, budget and immutable
Forge launch context. On retry verify committed readback before returning it.

With [lifecycle enforcement](lifecycle-decisions-v1.md#native-writes) on,
run native `Transfer` as C, with K, child ID as `work_id` and B as
successor. Classify child and B independently on their owners. Query
the configured authority for each managed participant only. Check generation,
source revisions, expiry and exact target binding again at commit. Unknown
classification or unavailable evidence refuses the change. With enforcement
off, omit only the lifecycle authority exchange. Always enforce the
handover proof, native checks and durable replay.

## Order and retry

Persist H and each K before sending. Bind H on first forward apply to the
owner and exact P and S, excluding concurrent handovers of either endpoint.
Keep this binding through forward completion. Release the pair on verified
P deletion or completed rollback while retaining the replay records.
Bind K to C, route and every request field. A preview observes only and grants no rights.
It reports eligible or blocked rows without queuing, consuming exceptions
or reserving the pair. Never use its K to apply. Retries with identical inputs
recover the same effects after fresh authorization. Different inputs under
one key conflict. A newly designated C uses fresh keys on the same H after
reconciliation. It cannot replay the former actor's receipts or bypass a
pending effect. Deduplicate effects across keys.

1. Establish S's readiness, then stop P under existing authority. After
   interruption look up the exact runtimes and verify the intended state
   before repeating either operation. Never start a second successor.
2. Apply P to S without `--final`. Snapshot eligible IDs and revisions for
   K, including the empty set. Retry K to settle that batch. A new pass
   uses a new K. Permit child changes after the initial applied batch has
   settled, even if new mail arrived. Exclude verified replies to H's
   copies from non-final batches and keep counting them as unread. Blocked or rejected unread rows need
   resolution and a fresh pass before advancing.
3. Move each direct child returned in `children` with its own K and N.
   Repeat an unanswered call verbatim. A committed retry returns its result
   before testing the now obsolete N. Refresh inventory after a competing
   change. Never adopt an unrelated child or increment again on lost reply.
4. Apply with `--final` and a new K, including when the first pass was empty.
   Repeat K for pending delivery. Scan again with a new K for late arrivals.
   A final pass with remaining children reports them and leaves the handover
   open. Move them and repeat the final pass.

Every transfer response refreshes counts and children even on replay.
Enumerate all authoritative machines in the owner's configured inventory,
including machines other than P and S. Compare exact parent identities in
all session records. Serialize the completion snapshot with child creation,
reparenting and mailbox admission. A skipped record, changed inventory,
unreachable machine or incomplete scan cannot yield success. Finish only
on a final applied result with `complete: true` and `children: []`.
This describes admitted mail at that instant. Repeat for later admission.
Keep P until rollback is no longer needed. Existing guarded deletion must
still check for unread mail and children.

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

After broker retirement, ordinary send refuses with `coordination-unavailable` and stores
nothing. A remote sender checks delivery for the refusal. Send a new message
to `forwarding.original_sender` instead. Never open a stopped inbox for
admission. `complete` says nothing about refused sends.

## Rollback before deletion

1. Stop S with existing authority. Drain or durably exclude pending
   forward attempts. Once S has stopped, recovery only reads prior decisions
   and settles or excludes those effects. Never initiate delivery to stopped S.
   Resume P under its original ID, machine and full
   creation time with a new incarnation. Verify native resume continuity
   and broker readiness. On interruption observe both exact sessions first.
   Reuse the verified resume, never recreate P under the old ID.
2. Apply one logical `--rollback` transfer under H with S as A and resumed
   P as B. Require the original S incarnation and the proved replacement
   of P. Atomically bind the reverse pair and close forward admission at
   the first reverse apply. Refuse other reverse pairs, a deleted or
   recreated P, an unproved resume or a new forward H for this reversal.
   A preview cannot consume the right to return.
3. Return unread transferred copies under the one-use rule. Also transfer
   unexpired unread mail first addressed to S, using ordinary transfer
   eligibility and the same deduplication. Leave handled copies handled.
   Never resurrect P's settled original. Retry the same K after interruption
   or uncertainty. A fresh K in rollback direction resumes the same reverse
   ledger, including any newly admitted rows, without another reversal.
4. Return only children whose forward receipt names this H and whose current
   direct parent is still S at the recorded post-change revision. Use
   `--rollback` with the observed child runtime, that revision and a fresh
   K per child. Ignore unrelated S children. A child moved away and back
   cannot be reclaimed using the old receipt. Inspect any divergence before
   continuing. An interrupted forward move leaves untouched P children in
   place. Replay the reverse transfer to refresh counts and the outstanding
   return set. Finish when `complete` is true and that set is empty.

For rollback `children` lists only outstanding verified returns. Missing
or conflicting evidence for a moved child blocks completion. A second
rollback attempt reads back settled rows and child receipts. It creates
no second copy and changes no revision. Keep spent markers independent
of caller rotation and ordinary mailbox retention.

## Refusals and audit

Authenticate before revealing endpoint or journal information. Check current
designation, owner, request binding, participants, stopped and ready evidence,
then operation preconditions. A request refusal authorizes no new mailbox,
outbox or lineage effect. Uncertain prior effects require readback. Return
the following HTTP status and CLI exit for the managed forms.

| HTTP / exit | Code | Condition |
| --- | --- | --- |
| 400 / 64 | `handover-invalid` | Bad media, shape, ID, option combination or identical endpoints |
| 400 / 64 | `lineage-invalid`, `role-requires-root`, `lineage-depth-exceeded` | Native placement, cycle, root or depth failure |
| 401 / 65 | `coordination-unauthorized` | Missing, invalid, delegated or stale session capability |
| 403 / 65 | `coordinator-not-current` | Designation differs, including an old incarnation |
| 403 / 65 | `handover-owner-mismatch` | Incorrect machine, ingress binding, grant or owner |
| 403 / 65 | `handover-role-invalid` | Either endpoint lacks the required role |
| 403 / 65 | `lineage-set-parent-forbidden` | Child outside the permitted direct relationship |
| 403 / 65 | `handover-rollback-forbidden` | No matching H, deleted predecessor, invalid return or repeat reversal |
| 403 / 65 | `handover-lifecycle-denied` | Lifecycle authority denied the write |
| 409 / 65 | `session-incarnation-conflict` | Mismatched session identity, runtime or generation |
| 409 / 65 | `session-state-mismatch` | Running or working source |
| 409 / 65 | `lineage-revision-conflict` | Stale N, including a return after another change |
| 409 / 65 | `handover-binding-conflict` | Key reuse with changed inputs or conflicting pair |
| 409 / 65 | `handover-order-invalid` | Phase prerequisite missing or forward admission closed |
| 409 / 75 | `lifecycle-changed` | Prepared evidence or policy changed before effect |
| 409 / 75 | `session-termination-in-progress`, `handover-reconcile-required` | Interrupted termination or unresolved effect |
| 503 / 69 | `coordinator-record-missing`, `coordinator-record-invalid` | Absent file, or unreadable, unsafe or malformed file respectively |
| 503 / 69 | `session-status-unknown`, `coordination-unavailable` | Unverifiable stop or unavailable destination broker respectively |
| 503 / 69 | `handover-evidence-unavailable` | Missing record, peer, inventory, lifecycle evidence, audit persistence or trusted transport |
| 503 / 69 | `handover-rollback-unavailable` | Installation lacks reverse support |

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
Record per-row IDs and outcomes privately. Persist audit intent before
mutation and finish it from the committed result on recovery. Never log
message bodies, credentials, capability paths or raw peer diagnostics.

## Deployment and implementation acceptance

Managed handover is off by default. Absence of the designation disables
all managed previews and writes. The operator controls activation with
that record alone. Existing operator commands stay available.

1. Leave the record absent during installation. Deploy the scoped relay
   routes and participating daemons, including every inventory host.
   Ordinary mail relay and succession-stop support alone are insufficient.
2. Before enabling, verify the same contract and stage on every participant.
   Each authenticated internal `observe` response includes `handover_stage`
   equal to `forward` or `reversible`. The authority compares these with
   its own stage on every request and before authorizing queued effects.
   A missing route, unknown schema, missing stage or mixed stages yields
   `handover-evidence-unavailable` on the calling daemon before any new
   effect. Never downgrade or retry through an operator route.
3. The operator installs the designation to enable the verified stage.
   Only unanimous `reversible` support yields `rollback_available: true`.
   To upgrade or disable, revoke first, settle decided work and retain the
   journal. Replace the designation after all participants agree again.
   Do not discard the forward evidence or reset H during the upgrade.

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
protected routes and one test owner. Register every machine and exact
session grant, install the test designation and configure lifecycle
authority evidence for managed participants. Exercise enforcement on and off.

- Use two daemon hosts. Put P and a child on the first, S and another
  child on the second. Run with C on each host in turn. Add a third
  daemon host for C to verify that neither endpoint must be local.
  The relay can run separately on one test host.
- Use matching handover v1 daemon and relay builds. Record their exact
  revisions. Check disabled and mixed-stage refusal, then run `forward`
  on all peers. Upgrade the same test installation to `reversible`
  with its journal intact and return mail moved under `forward`.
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
