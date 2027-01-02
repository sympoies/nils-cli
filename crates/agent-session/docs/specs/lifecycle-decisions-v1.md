# Read-only lifecycle decisions v1

Use one item for a single preview. Replay the [request](fixtures/lifecycle-decisions-v1.request.json)
from the repository root and compare the parsed result with the [response](fixtures/lifecycle-decisions-v1.response.json).

```sh
agent-session lifecycle-decide --batch-stdin --format json \
  < crates/agent-session/docs/specs/fixtures/lifecycle-decisions-v1.request.json
```

This command evaluates supplied observations without inspecting live targets.
It never reserves, journals, launches, delivers, mutates a registry or calls a
provider. Even `Eligible` only describes the proposed next step. The writer
authenticates the actor, selects authoritative policy and evidence, locks,
revalidates versions and performs a conditional write. A candidate ID cannot
prove permission or completion. Keep message contents, credentials and
transcripts out of every field.

## Request schema

Send one JSON object of at most 1 MiB with `schema_version` set to
`agent-session.lifecycle-decide.v1` and an `items` array of 1 to 256 objects.
Each contains a unique `correlation_id` and an `input` object. Unknown fields
are errors. Identifiers and codes contain 1 to 128 ASCII letters, digits,
dots, underscores, colons or hyphens. Repository path components follow the
same rule. For Start and Transfer, `work_id` also accepts a GitHub issue
reference such as `github:owner/repo#17` (at most 256 ASCII bytes, positive
issue number). The slash and number sign remain invalid in `request_id`.

Times are signed Unix seconds and revisions are unsigned 64-bit
integers. Names and enum values are case sensitive.

| Input field | Required representation |
| --- | --- |
| `as_of` | Explicit evaluation time |
| `actor` | Identity with `machine`, `session_id`, `created_at` and `incarnation` |
| `intent` | Object with `request_id`, `action`, `mode` (Manual, Automatic or Forced), target identity `target` and `reason_code` |
| `policy` | Object with `revision` equal to 1 and unsigned 32-bit `max_age_seconds`. Include unsigned 32-bit `idle_seconds` only for Automatic or Forced Close, where it is required |
| `facts` | Independently observed `action`, target identity `target` and array `samples`. Action parameters and target must match the intent |
| `candidate` | Optional previous decision ID (43 base64url characters) for comparison |

Each sample has an `identity`, `field`, `unit`, absolute integer `value`,
`observed_at`, source identifier `source` and `revision`. For unavailable
observations send `value: null` and a `missing` reason (Absent, Offline,
RateLimited, Stale, Invalid or Unknown). Omit `missing` or use null for
observed values. Only supply `retry_at` when the source provides a time.
Duplicate (full identity, field) pairs are invalid. A sample for another
incarnation cannot satisfy a check. An omitted required sample yields null
evidence with reason Absent. Stale or invalid observations also yield null.

## Policy revision 1

The adapter constructs one stage for the first write boundary with no
exceptions or receipts. The input cannot select steps, remove checks or
assert a grant. Actions without parameters are strings. For parameterized
actions use an object such as `{"Send":{"message_id":"notice-1"}}`.
Successors and reviewers are full identities. PR numbers are positive
integers and generations must fit a nonnegative signed 64-bit quantity.

| Action and parameters | Step | Mandatory checks |
| --- | --- | --- |
| Close | Freeze | Unread, Working, Uncommitted, Unpushed, OpenPullRequests and all six Outstanding counts equal zero. Automatic and Forced also require LastProgress at least idle_seconds ago |
| Start (work_id) | Reserve | Slots ≥ 1 and Outstanding Work = 0 |
| Transfer (successor, work_id) | Reparent | ParentRevision and RouteRevision ≥ 0 and Outstanding Job = 0 |
| ClearParent | Reparent | Same checks on the child, without a successor |
| Restart | Restart | Working and Outstanding Job = 0 and ConversationAvailable = 1 |
| Resume (conversation_id), SwitchAccount (binding_id), Reset, Compact | Resume, SelectAccount, Reset, Compact respectively | Restart checks plus ShortQuota and WeeklyQuota ≥ 1. Reset also requires Unread and Outstanding Work = 0 |
| Send (message_id) | Deliver | RouteRevision ≥ 0 and MessagePersisted = 0 |
| Wake (message_id) | Wake | MessagePersisted = 1, Unread ≥ 1 and Working = 0 |
| Submit (event_id) | Submit | InputLength and Working = 0 |
| Assign (repository, number, head, generation, reviewer) | Assign | AssignmentGeneration equals generation and LedgerRevision ≥ 0 |

Use `{"Outstanding":"Child"}` for an obligation field. The six obligations are
Child, Work, Review, Delivery, Job and Ownership. Units follow the shared
`Field::unit()` contract.

| Unit | Fields |
| --- | --- |
| Messages, UnixSeconds | Unread, LastProgress respectively |
| Flag (0 or 1) | Working, Removed, ConversationAvailable, MessagePersisted |
| Files, Commits, PullRequests | Uncommitted, Unpushed, OpenPullRequests respectively |
| Count | Outstanding, Slots, BackgroundProcesses |
| Characters | InputLength |
| Tokens | ShortQuota, WeeklyQuota |
| Percent | ShortPercent, WeeklyPercent |
| Generation | AssignmentGeneration |
| Revision | ParentRevision, RouteRevision, LedgerRevision |

## Response schema

Exit 0 with `schema_version` set to `cli.agent-session.lifecycle-decide.v1`,
`ok: true` and one entry in `data.results` per item in request order. Match
by `correlation_id`. Each entry has either a `decision` or an `error.code`
(invalid-input, invalid-policy, invalid-sample or duplicate-sample).
Malformed JSON, invalid framing, size violations or duplicate correlations
fail the batch with exit 64, `ok: false` and `error.code` set to
`invalid-lifecycle-batch`. Diagnostics omit input values.

The decision is the serialized `nils_common::lifecycle::Decision`. It includes
`actor`, `target`, `decision_id`, `outcome`, nullable `step`, ordered `reasons`
and `evidence`, `expected_versions` (policy revision and field/revision pairs),
`next` and nullable `retry_at`. Reasons retain actual and required values,
unit, field, source and observation time. Evidence retains the value, unit,
source, revision, observation time, missing reason, retry time and exemption
flag. Compare parsed objects with canonical key ordering and preserve array order.

The actor can preview `Execute(step)` for Eligible. Denied requires
ResolveBlocker, EvidenceNeeded requires RefreshEvidence and Changed requires
Recompute. A known blocker precedes missing evidence. Partial observations
never qualify. Fresh resampling alone preserves the ID and updates the
observation time. A changed relevant revision invalidates the candidate.
Writers alone can establish the receipts needed for completion or reconciliation.

## Writer authority evidence

The writer sends the caller's `request_id` unchanged for each query. Each
query has a fresh `correlation_id`. The authority supplies the operation
generation independently of both identifiers and the runtime generation.

In `agent-session.lifecycle-authority.response.v1`, a positive `generation`
requires an expiry. A response such as
`"generation": null, "missing": "Absent", "expires_at": null` means the
authority cannot establish the generation. The writer refuses with
`EvidenceNeeded` and `authority-generation-missing`. Omitting the generation,
omitting the reason for a null generation or attaching a reason to a known
generation is a schema error. Neither refusal permits an effect.

## Native writes

The proposed [domain handover](domain-handover-v1.md#mutation-and-recovery)
keeps the authenticated coordinator as actor for `Transfer`. The child
writer verifies a remote successor through its owning daemon. Disabling
enforcement leaves the handover and revision checks in force.
For a [handover parent change](domain-handover-v1.md#parent-decisions)
the second preparation is the last authority check. Once the relay
decides commit, later policy changes or expiry cannot cancel the write.

The [operator policy](../runbooks/session-lifecycle.md#lifecycle-enforcement)
controls enforcement for start, parent change, close and destructive
recovery. With enforcement off, operations retain their native checks and
do not need a key or authority. With enforcement on, unclassified records
return `EvidenceNeeded`. The native boolean `lifecycle_managed` selects
external checks independently for each participant. An unmanaged participant
never goes to the authority. An authenticated session acts as itself. Local
operators and authenticated machine requests use the configured operator.
Audit labels, lineage and a supplied preview grant no rights.

For parent change and delete use `--request-id KEY` or JSON `request_id`.
For Start supply `--operation-id UUID` or JSON `request_id`, a canonical
UUIDv7. Console forwards the same key for a session or service start.
Reconciliation inspects the original receipt without resubmitting the
launch. Omission generates a new UUIDv7, which cannot match a previously
recorded replacement. Each key identifies one actor,
exact target, action and set of parameters across transports. The private
operation directory outside session storage retains binding and proof
digests, native preconditions, generation and step progress. It contains no
raw arguments, prompts, message bodies, transcripts or credentials. An
attempt without confirmed readback returns `Reconcile`. A confirmed replay
does not launch, increment a revision or remove a directory again.

For Start, use the sole issue as `work_id`. For multiple issues, select one
of them with `--work-id` or JSON `work_id`. Without issues, supply an opaque
identifier. The program alone never identifies work. Managed starts without
a unique choice return `work-id-missing` or `work-id-ambiguous`. Unmanaged
starts use the new session ID. A replacement still needs native capacity.
Only the authority can excuse an outstanding predecessor with the
`seat-replacement` exception on Outstanding Work. A never-registered target
can receive generation 1 from a complete registry read.

Transfer uses the child session ID as `work_id` and verifies each managed
participant. ClearParent has no successor. Close needs local turn, unread,
exact child membership and, for managed records, worktree evidence. Explicit
orphan acknowledgement allows a known set of children. Changes to its
membership invalidate admission even when the count stays the same.

The writer releases local locks during every authority read. It verifies
each answer against the complete request, source revisions, generation and
deadline. Under native gates it resamples local evidence before each
eligible effect. Reservation uses admission, the session record and lineage
locks. Reparenting uses the lineage lock and sorted nonblocking record
locks. Close holds the record lock, checks the parent and protects turn
and message admission through teardown. No authority answer survives the
operation. A changed observation prevents the effect. Missing or expired
evidence cannot be replaced by a local estimate.
