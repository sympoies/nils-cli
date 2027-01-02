# Session Coordination V1

## Status and ownership

- Status: implementation contract for `agent-session` coordination.
- Schema family: `agent-session.coordination.v1`.
- Owner: `nils-agent-session`.
- Compatibility: additive to `agent-session.session.v1`; clients that do not
  use coordination retain the current start, run, resume, list, glance, send,
  delete, activity, and serve contracts.

This specification defines privacy-preserving collision awareness for managed
agent sessions. Broker/session lifecycle automatically supplies presence and
checkout identity. Optional declared work context refines that presence; it is
never inferred from a prompt, transcript, log, glance, terminal bytes, or
assistant response. A mailbox is available only when metadata cannot resolve a
material uncertainty. Formal delegated implementation still uses the
provider-backed dispatch workflow.

## Threat and trust model

- Session IDs, incarnation IDs, claim IDs, message IDs, revisions, and public
  work-context fields are selectors and fences. They are not credentials.
- Every owner, sender, recipient, lease, and mailbox mutation is authenticated
  by a private per-incarnation capability created by the session broker.
- A capability is projected to the managed process through a 0600 file. CLI
  examples use `--capability-file`; the managed runtime may instead provide the
  trusted `AGENT_SESSION_CAPABILITY_FILE` path. Secrets are never accepted as
  public identifiers or emitted in argv, JSON, errors, logs, or provider data.
- Each broker incarnation also pre-creates one empty owner-only checkpoint file
  below that session's `0700` coordination directory and projects its exact
  path through `AGENT_SESSION_CHECKPOINT_FILE`. The filename binds the SHA-256
  digest of `AGENT_SESSION_RUNTIME_ID`; replacement removes the prior
  incarnation's file. This file is a private data-transfer boundary, not a
  credential, and does not relax checkpoint authentication or revision fences.
- Peer summaries and mailbox bodies carry cooperating-session messages.
  Recipients apply the [verification guidance](coordination-mailbox-v1.md#recipient-guidance)
  before acting: check the trusted sender list and start-prompt scope, or ask
  the sender once while continuing other in-scope work.
- The optional HTTP server has separate operator authentication. Knowing its
  bearer token does not manufacture a session capability, and knowing a
  session capability does not grant server-operator authority.

## Storage and locking

Session creation treats `<state-dir>` and `<state-dir>/sessions` as private trust ancestors. Each final
path component must be a current-user-owned directory and must not be a symlink. A newly created or
existing safe ancestor is opened without following its final component and tightened through that
directory handle to mode `0700` before any lifecycle-lock mutation. Session creation then opens or
creates `session-locks` relative to the pinned state root and opens the exact lock file with no symlink
following. The validated state-root, `sessions`, and leaf-session descriptors remain pinned through
record initialization and provider handoff.

Initial prompt, session, activity, coordination, and rollback mutations resolve through the pinned
descriptors; stable device/inode identity checks fence provider transport from a replaced pathname. The
same-user pathname-replacement limitation in [Operation
lease](coordination-schemas-v1.md#operation-lease) still applies at the provider boundary: this contract
prevents the CLI from redirecting its own storage mutations, but it is not an OS isolation boundary
around a later provider open. Hardening is deliberately non-recursive: existing sessions and unrelated
state remain unchanged.

Symlinked, foreign-owned, non-directory, or identity-changing ancestors fail before session or provider
side effects with `session-state-ancestor-untrusted`; unavailable metadata, creation, open, or permission
repair fails with `session-state-ancestor-unavailable`.

The private coordination root is `<state-dir>/coordination`, mode 0700. Regular
files containing coordination state or credentials are mode 0600. The root must
be owned by the current user, must not be a symlink, and must remain canonically
below the selected state directory. An untrusted owner, symlink escape, or
unrepairable permission drift fails before mutation.

One bounded registry lock serializes claim evaluation, claim acquisition,
operation leases, mailbox transitions, notification receipts, expiry, and
cleanup. Default lock timeout is 2 seconds. Lifecycle provisioning, revocation,
and notification admission checks retry transient lock contention within a
six-second monotonic budget, with capped backoff between attempts. TUI manual
input cancellation uses the same budget for transient session-record locks;
identity, account authorization and invalid state failures are not retried.
The launcher-owned broker exit hook retains its two-second lock wait so its
exit cleanup retry fits the graceful termination deadline. No command
waits indefinitely.

Exhausted lifecycle contention preserves `coordination-lock-timeout` and adds
`error.details.retryable`, `next_action`, and bounded `recovery` metadata.
A failed create reports `retry-create` and `not_created` only after verified
runtime cleanup. Incomplete cleanup forbids blind create retry.

A resume provisioning timeout reports `retry-resume` and `prior_restored` only
when the new broker was proven not admitted, runtime cleanup was confirmed, and
the prior record, activity and startup artifacts were fully restored. That
never-admitted incarnation needs no revocation. Uncertain admission, cleanup or
restoration retains the rollback refusal; callers must inspect the same session.

Delete/archive retains the original addressable record on exhaustion and reports
`retry-delete`/`retry-archive` and `record_retained`; an exact retry completes the
persisted termination transition. It never retries the provider launch or
discards authority fences.
Writes use atomic replace and fsync ordering suitable for crash recovery.

The private store may contain bodies and capability digests. Public projections
are separately constructed and never serialize those fields.

### Deleted Codex receipt storage

The private evidence format is `agent-session.deleted-codex-resume.v1`.
Eligible Codex deletions with `--if-stopped` or `--if-idle` take the provider
conversation lock before the session record lock. The writer rereads the
source, checks the applied binding and verified exit, and stages a private
receipt. A staged file alone grants no authority.

The writer holds both locks through revocation, the session directory rename
and publication. Only after a successful rename and a closed broker check
can publication replace the registry entry for this conversation. An
interruption after the rename can leave the source deleted without published
evidence. Retrying deletion cannot activate an earlier stage.

- The writer atomically stores at most 64 KiB of canonical JSON in
  `<state-dir>/deleted-codex-resume/<receipt-id>.json`. The directory is
  owner-only. Reads require a private, single-link regular file and reject
  symbolic links. The receipt records the deletion and expiry times, boot
  digest, provider and conversation, source identity and generation, applied
  account and revision, canonical provider root and working directory, tmux
  name, current and prior runtime identities, and the relative rollout path,
  byte count and SHA-256. No session document or transcript is embedded.
- The private registry holds at most 4,096 entries keyed by SHA-256 of
  `codex:<conversation-uuid>`. Each entry independently binds the receipt ID,
  SHA-256 of the exact file bytes, incarnation and expiry. Verification also
  requires the matching stopped broker with revoked capability, matching
  runtime evidence and settled operations. The registry is the local trust
  boundary. A user able to rewrite both stores can also replace this proof.
- The evidence is scoped to one admission in the same store and boot. It
  expires at most 24 hours after verified deletion. Future deletion times,
  missing boot identity and the exact expiry instant all fail verification.
  Verification never consumes or repairs evidence. Registry maintenance
  expires entries. The hourly service sweep examines at most 64 directory
  entries per pass. It removes expired receipts and reclaims unregistered
  files, including consumed receipts, only after checking the file identity
  and schema. For unexpired files it must also acquire the existing
  conversation lock without waiting and confirm the registry no longer
  references the receipt. This protects a stage awaiting publication.

### Local admission after guarded Codex deletion

Only local `start --resume` and `--check-resume` can consult this evidence,
and only after a successful source scan returns zero records. The daemon
and move protocol retain their existing requirements. A busy, unreadable
or conflicting source cannot be bypassed. The original source ID must
remain absent. The CLI checks the exact tmux name, current and prior
process boundaries, move exclusions, account applicability, broker listing
and transport. An omitted account resolves from the receipt. An explicit
account must agree.

Discovery must finish within the provider scan budget and find one matching
file across the original sessions tree, even when multiple files name the
same working directory. The CLI checks the relative path, canonical cwd,
metadata, byte count and SHA-256 on a single opened file. It compares file
identity and timestamps before and after reading. A read-only check makes
no claim and creates no socket, prompt, credential or operation.

Start drops the observational source locks before taking the destination
control lock and then the conversation lock. It releases destination control
and repeats admission under conversation exclusion. After runtime preparation
it rescans, requires zero matching records and checks the former ID's directory
is absent without following links. The replacement must have a different ID.
There is no matching source guard in this case. Locking a vanished ID could
deadlock two starts that request each other's former IDs.

Under the registry lock, start verifies
the exact entry, receipt bytes, time, boot, broker and effects again and
atomically removes the entry. That lock is released before ordinary creation.
The conversation lock and any matching record guards remain held through
persistence and launch. A failed or uncertain claim cannot launch. A committed claim
stays spent even if launch fails or its result is lost.

Provisioning a broker for the conversation invalidates older authority in
the same registry commit. Revocation also invalidates it for sessions that
learned the conversation after provisioning. Guarded deletion can publish
fresh evidence only after the normal deletion commit.

## Coordination modes and automatic presence

Every managed session has one additive `coordination_mode`:

| Mode | Behavior |
| --- | --- |
| `advisory` | Default. Automatic presence and optional context produce privacy-safe warnings; overlap or coordination failure never denies work. |
| `enforce` | Opt-in. Raw claim coverage, atomic operation admission, and exclusive checkout writer semantics may deny mutation. |
| `off` | No agent-session collision warning or admission. Other safety, consent, delivery, intent, secret, and validation hooks are unaffected. |

Older `agent-session.session.v1` records without the additive field deserialize
as `advisory`. Managed tmux runtimes receive
`AGENT_SESSION_COORDINATION_MODE` alongside their session ID, state directory,
runtime ID, and capability path. Each broker projection persists the same mode;
older broker projections without the field default to `advisory`.

A ready, heartbeat-fresh broker plus its matching session record is an active
presence record. Presence begins during held launch, follows the exact runtime
incarnation, survives launcher exit, rotates on resume, and becomes inactive on
broker stop, target exit, or delete. No claim is required. A peer in `off` mode
does not participate. A process launched outside `agent-session` has no managed
identity and is outside this coordination universe.

Presence derives only:

- a private-keyed fingerprint of the canonical checkout root;
- the canonical repository path from the checkout origin when available;
- the public managed session selector and mode; and
- optional explicitly declared provider and path context.

Raw checkout paths, capabilities, host/user identity, prompts, transcripts,
logs, terminal bytes, and mailbox bodies are never projected.

## Contract map

| Need | Canonical contract |
| --- | --- |
| Coordination schemas v1 | [Coordination schemas v1](coordination-schemas-v1.md) |
| Coordination mailbox v1 | [Coordination mailbox v1](coordination-mailbox-v1.md) |
| Coordination runtime and recovery v1 | [Coordination runtime and recovery v1](coordination-runtime-v1.md) |
| Coordination CLI and HTTP v1 | [Coordination CLI and HTTP v1](coordination-interface-v1.md) |
| Coordination federation and service messages v1 | [Coordination federation and service messages v1](coordination-federation-v1.md) |

## Versioned schemas

See [Versioned schemas](coordination-schemas-v1.md#versioned-schemas).

### Work context

See [Work context](coordination-schemas-v1.md#work-context).

### Conflict result

See [Conflict result](coordination-schemas-v1.md#conflict-result).

### Operation lease

See [Operation lease](coordination-schemas-v1.md#operation-lease).

### Operator provider-turn reconciliation

See [Operator provider-turn reconciliation](coordination-schemas-v1.md#operator-provider-turn-reconciliation).

### Message

See [Message](coordination-schemas-v1.md#message).

### Recipient notification policy

See [Recipient notification policy](coordination-schemas-v1.md#recipient-notification-policy).

### Broker status

See [Broker status](coordination-schemas-v1.md#broker-status).

### Managed first-heartbeat readiness

See [Managed first-heartbeat readiness](coordination-schemas-v1.md#managed-first-heartbeat-readiness).

## Scope grammar and canonicalization

Coordination uses a provider-neutral lowercase project path with two or more
components and at most 512 characters including slashes. Each component
contains 1–100 ASCII letters, digits, dots, underscores or hyphens. Network
origins retain every group in the path and omit the authority and `.git`
suffix. Local filesystem origins contribute only the parent and project names.
Claims, scopes and targets compare the entire path. Checkout fingerprints
remain independent of the remote and still identify a shared checkout when
claims name different repositories.

Provider references are `(kind, repository, numeric id)`. New plan references are rejected;
historical values remain readable in v1 projections and are ignored for
conflict matching.

V1 scope kinds are closed:

| Kind | Value | Overlap rule |
| --- | --- | --- |
| `repository` | fixed value `.` | Conflicts with every scope in the same repository. |
| `path-exact` | normalized repo-relative file/path | Conflicts with the same exact path and a covering prefix. |
| `path-prefix` | normalized repo-relative path without a trailing `/` | Conflicts with equal, ancestor, or descendant prefixes and contained exact paths at `/` boundaries. |

Unknown kinds are rejected. Empty, absolute, host-qualified, home-relative,
symlink-escaped, and dot-segment path values are rejected. Canonicalization is
byte-stable across CLI and HTTP.

Worktree values are non-reversible HMAC-SHA256 fingerprints using a private
registry key and a public key epoch. Raw checkout paths never enter the
registry projection. An unknown epoch is incomparable rather than clear.

### Conflict truth table

| Candidate versus peer | Result |
| --- | --- |
| Same active worktree fingerprint | `conflict` |
| Same provider ref | `conflict` |
| Same repository with overlapping closed scopes | `conflict` |
| Same repository with omitted, broad, or incomparable scopes | `potential_conflict` |
| Relevant live peer without valid/supported context | `unknown` |
| Complete relevant universe, all comparable and disjoint | `clear` |
| Incomplete universe with permissive projection requested and no known overlap | `no_known_conflict` |

The authenticated subject is excluded by exact session ID plus incarnation.
An explicit candidate is not removed merely because its fields resemble the
subject. Conflicting selectors or a missing subject for a self check fail.

## Relevant-peer universe

The authoritative claim transaction reads every non-expired managed session in
the selected registry snapshot. A peer is relevant when it is live or the
registry cannot safely establish terminality. Replaced, released, or expired
incarnations are retained for bounded audit but are not active conflicts.
Corrupt, oversize, future-schema, or partially upgraded peer records make the
view incomplete; they do not disappear from classification.

Standalone `check` and `advise` are advisory. Automatic presence includes every
ready managed peer even when no claim exists. Only raw `claim` combines
claim-to-claim evaluation and acquisition
under the same registry lock. Two concurrent definite contenders cannot both
receive an admitted claim.

## Authentication and authorization matrix

| Operation | Required authority |
| --- | --- |
| status/advise | current managed session capability when managed; an invocation without managed identity returns an explicit non-participating result |
| high-level set/clear/acknowledge | current managed session capability and incarnation, inferred from the environment |
| work-context show/session check/candidate check | public registry read; HTTP additionally requires the server operator token |
| self check/claim/renew/release | matching session capability and incarnation |
| operation admit/complete/reconcile | matching session capability, active claim, and execution token/proof |
| operator provider-turn reconcile over HTTP | server operator token only, exact current runtime/activity/turn selectors, confirmed inactive attestation, and quiescent authoritative broker |
| message send | matching sender capability |
| inbox/show/ack/reply/wait | matching recipient capability |
| broker status | public registry read; HTTP additionally requires the server operator token |
| broker adopt/reconcile | local lifecycle lock plus proof selectors matching an unchanged, live, exact persisted runtime whose broker is demonstrably lost |
| operator operation reconcile over HTTP | server operator token, exact current session incarnation/generation, exact nonterminal lease revision, confirmed inactive attestation, and no live exact descendant |
| HTTP registry-wide candidate check | server operator token; explicit subject/candidate rules still apply |

Capabilities rotate on resume/replacement and are revoked on delete/target exit.
Wrong principal, stale incarnation, wrong revision, wrong operation token, or
cross-principal idempotency reuse fails without revealing the expected value.
Recovery proof files contain only schema, incarnation, and generation selectors;
they never embed the server/operator token.

## Claim state machine

States are `active`, `stale`, `released`, and `expired`.

- `claim` validates the candidate, authenticates the subject, expires stale
  records, evaluates the complete snapshot, and creates one active 30-minute
  claim only when no `conflict` exists.
- `potential_conflict`, `unknown`, and `no_known_conflict` are returned as
  advisories in v1 and do not independently hard-block acquisition.
- `renew` requires claim ID, current revision, same incarnation, and a live
  broker. Heartbeat occurs before half the TTL.
- `release` is idempotent for the same principal/request and never affects a
  different incarnation. Release or replacement is rejected while a bound
  operation remains `active`, `completing`, or `reconcile_pending`.
- Broker loss marks the owner unavailable for new operations and eventually
  stales the claim. Pane liveness alone cannot renew a claim.

High-level `set` owns the ordinary mechanics: it infers the current session and checkout, canonicalizes
optional issue/PR/path/plan fields, reuses an unchanged active context idempotently, and replaces a
changed context without requiring a caller-supplied file, revision, claim ID, or idempotency key. In
advisory/off mode a definite overlap is returned but does not reject the declaration. In enforce mode it
retains raw claim conflict rejection. High-level `clear` is idempotent and still refuses to orphan a
nonterminal enforce operation.

`set --if-absent` is the atomic integration form: while holding the registry lock it returns an existing
active declaration unchanged, including its tier, references, scopes, summary, claim identity, and
revision; only a session with no active declaration creates the supplied context. It never replaces or
downgrades a concurrently established declaration.

Acknowledgement is keyed to the exact session incarnation and the most recent
canonical advisory observation, and expires after a caller-selected duration
of at most eight hours. It suppresses repeated hook rendering only when peer
incarnations, reasons, repositories, and availability are unchanged. Target
churn covered by the same known overlap remains suppressed to avoid per-file
warning spam; a target that changes the reason or repository warns again.
`advise` continues to return the actual reasons and severity.

## Operation lease state machine

States are `active`, `completing`, `reconcile_pending`, `completed`, `failed`, and `abandoned`;
`expired` is accepted only as a retained backward-compatible terminal state.

- `admit` re-evaluates peers atomically and proves every canonical filesystem
  scope and provider reference is a subset of the authenticated active claim
  before creating a 30-minute lease. Filesystem targets bind each repository to
  a canonical checkout whose `origin` matches the declared repository.
- Opaque repository effects, including shell operations, require an explicit
  repository scope covering the canonical checkout. Retired private grants do
  not widen an active claim.
- A 30-minute claim does not release a known long operation. Reaching the
  operation safety TTL moves `active` to fail-closed `completing`; it never
  asserts terminality or removes the bound claim's exclusion.
- A matching working activity identity or exact live descendant renews the
  operation. Pane/process-group liveness by itself never renews it.
- `complete` is idempotent from `active`, `completing`, or
  `reconcile_pending` and first persists the terminal tool result in a bounded
  broker-owned queue without raw stdout/stderr. The authenticated heartbeat
  sidecar drains that queue after caller loss; an event accepted before the
  safety TTL remains valid across the exact `active` to `completing` revision
  transition and across the exact original revision to `reconcile_pending`
  transition. Reconcile drains already-persisted completion events before it
  may advance an operation lease.
- `reconcile` repairs a missed completion only when the token digest matches and
  controller-owned state proves the unchanged exact persisted runtime stopped,
  or when two superseding-activity/no-descendant observations at least five
  seconds apart move `reconcile_pending` to terminal. A newer controller turn
  identity is superseding even while that new turn is working; progress within
  the same turn is not. Unknown activity and caller-supplied idle or descendant
  booleans are not accepted as proof.
- Uncertain heartbeat or proof blocks later owner operations and competing
  admission until validated recovery; it does not silently expire an active
  mutation.
- An expired lease is reclaimable. Registry maintenance renews a lease while its own turn is working or
  its exact descendant is live and the broker heartbeat is fresh, so a lease that reaches the safety TTL
  produced no renewal evidence for the whole TTL. Full registry maintenance, the counterpart of that
  renewal, first drains any persisted completion event of an expired nonterminal lease, whose outcome
  wins. It changes a remaining one to `abandoned` with outcome `ttl-expired-inactive` only when the lease
  belongs to its session's current incarnation, the unchanged exact persisted runtime still runs, and
  controller-owned evidence shows the lease's own turn superseded with no live descendant.

  Until then, admission fails with `coordination-unavailable` and notifications stay fenced. Reclaim
  needs no execution token and never changes the bound claim, so an idle worker whose lost lease blocked
  its own wake becomes deliverable again.
- Recovery evidence is turn-scoped. Both `reconcile` and the expired-lease
  reclaim treat a newer controller turn with no live exact descendant as proof
  that the lease's call is inactive; neither receives agent-scoped evidence.
  A mutation still running from a background subagent after its admitting turn
  ended, which also supplies no descendant identity, is therefore unsupported
  under `enforce` coordination: it can be finalized while it runs. Run
  mutations in the foreground turn that admitted them.
- Exact non-executing recovery uses authenticated `broker prepare-admission-proof`
  and `broker proof`, as specified in [Broker evidence v1](broker-evidence-v1.md).
  Preparation binds the existing admission request digest without issuing or
  replaying admission. Only an exact retained active operation with no outcome
  can restore its issued lease; uncertainty grants no execution authority.
- Exact `admit` replay remains supported for older consumers and producers.
  A guard replays the unchanged idempotency key, token and targets, then uses
  `complete` or `reconcile`. Proof-capable consumers prefer evidence to replay;
  neither aggregate counts nor missing retention prove terminality.

## Idempotency

Every mutation requires an idempotency key of 8 through 128 printable ASCII
bytes. Receipts bind principal, incarnation, operation, canonical request
digest, and outcome for 24 hours.

- Same key and same digest returns the original outcome.
- Same key with a different request under the same principal, incarnation, and
  operation returns `idempotency-key-reused` with no request content. The same
  raw key in another principal/incarnation/operation namespace is independent.
- Receipt cleanup is bounded and never removes a live claim, operation, or
  unread message needed to explain the retained outcome.

Receipt retention is bounded on two axes, and both are normative:

| Limit | Value | Scope |
| --- | --- | --- |
| Receipt count | 4,096 | per principal |
| Receipt count | 32,768 | whole registry |
| Aggregate serialized receipt bytes | 4 MiB | per principal |

The count limits bound how many outcomes a principal may retain; they do not
bound their size, because an outcome is an arbitrary JSON value. The byte
budget bounds the sum of one principal's serialized receipts, so a principal
holding far fewer receipts than the count quota cannot retain an unbounded
amount of memory or disk. It is recomputed from the registry rather than
cached, so it survives a broker restart unchanged.

The byte budget is per principal only; there is no registry-wide byte limit on
receipts. Enough distinct principals at full budget reach the whole-registry
cap, which surfaces as a failed registry write rather than a per-request
`quota-exceeded`. The registry cap, not the receipt budget, is the outer bound
on total retention.

At either per-principal axis, or at the whole-registry count, admission first
plans to evict that principal's oldest finished receipts (earliest expiry
first) until the new receipt fits, and applies the plan only when it is enough
to admit the receipt. A receipt
is finished when it has expired, or when its outcome names a `message_id` whose
message is `acknowledged`, `expired`, `deleted`, or no longer retained. Receipts
for `unread` or `read` messages, and receipts whose outcome names no message
(claims, operations), are never evicted. Evictions are counted cumulatively per
principal with the latest eviction time; a record idle for one receipt TTL is
removed lazily by a later eviction. A replay of an evicted key reads as a fresh request, so only finished
work is ever exposed to that, and only once the principal is full.

Full registry maintenance also compacts finished receipts proactively, so the
registry does not stay near its high-water mark. A receipt is compacted when
its outcome names a message that has been `acknowledged`, `expired`, or
`deleted` for at least five minutes (the terminal retention window), or that is
no longer retained. Receipts for `unread` or `read` messages, receipts whose
outcome names no message, and receipts whose expiry lies more than one receipt
TTL ahead (remote receive receipts, which keep the envelope replay window) are
never compacted. Compactions are counted per principal alongside evictions and
summarized in `message audit` (`receipt_usage.compaction`).

A compacted receipt leaves a fence for the rest of its original TTL: the receipt
key, a 16-character digest prefix, the `message_id`, and the expiry
(`receipt_fences`; at most 32,768, nearest expiry dropped first). A retry of the
same request replays `{"message_id": ..., "receipt_compacted": true}` instead of
delivering again, and a different request under the same key returns
`idempotency-key-reused`, as for a live receipt. Only the outcome payload is
lost; clients that parse a replayed outcome must accept this thin shape.

A fence for a `message-send` receipt also keeps the sending principal and incarnation, so the
provider-incident reconciliation (`auth_incident_receipt`) still matches its
stable key across a runtime replacement and replays the fenced message. Receipts
evicted at a cap leave no fence. The counters and fences are additive registry
fields that older readers ignore; an older writer that rewrites the registry
drops the fences.

Registry writers remove `.registry.json.tmp-*` files older than ten minutes
while holding the registry lock; every registry writer creates its temporary
file under that lock, so none of them has a live owner.

If the principal's finished receipts cannot make room, the store returns
`quota-exceeded` before the transition and evicts nothing. Replacing an existing receipt charges
only the difference, so a replayed request is not billed twice.

## Mailbox limits and state machine

See [Mailbox limits and state machine](coordination-mailbox-v1.md#mailbox-limits-and-state-machine).

### Same-session resume continuity

See [Same-session resume continuity](coordination-mailbox-v1.md#same-session-resume-continuity).

## Notification ownership

See [Notification ownership](coordination-mailbox-v1.md#notification-ownership).

## Managed launch and broker boundary

See [Managed launch and broker boundary](coordination-runtime-v1.md#managed-launch-and-broker-boundary).

### Operator recovery after an external runtime stop

See [Operator recovery after an external runtime stop](coordination-runtime-v1.md#operator-recovery-after-an-external-runtime-stop).

## CLI contract

See [CLI contract](coordination-interface-v1.md#cli-contract).

### Managed-session readiness

See [Managed-session readiness](coordination-interface-v1.md#managed-session-readiness).

## HTTP coverage

See [HTTP coverage](coordination-interface-v1.md#http-coverage).

## Public list and glance additions

See [Public list and glance additions](coordination-interface-v1.md#public-list-and-glance-additions).

## Stable failure codes

See [Stable failure codes](coordination-interface-v1.md#stable-failure-codes).

## Validation matrix

See [Validation matrix](coordination-interface-v1.md#validation-matrix).

## Cross-host mailbox federation v1

See [Cross-host mailbox federation v1](coordination-federation-v1.md#cross-host-mailbox-federation-v1).

## Owned child sessions v1

For Console resume preflight refusals, `error.details.reason` is one of the
following closed set when a transport or binding branch supplies it:
`daemon-route-missing`, `daemon-answer-unreadable`, `preflight-schema-mismatch`,
`preflight-binding-mismatch`, `relay-config-missing`, `relay-request-invalid`,
`console-route-missing`, or `console-answer-invalid`. The public error code
remains `resume-unsupported`, with `session_created:false` and
`safe_to_retry:false`. Reasons contain no upstream response content or credentials.

`agent-session start --via-console [--machine MACHINE]` starts a session through Agent Console instead of
launching tmux locally. Agent Console owns the new session for the same principal that owns the calling
managed session, so the child appears in that owner's console list and board and can be attached. The
command runs inside a managed session, with a scoped worker delegation, or as an admitted service
([Service Console starts v1](#service-console-starts-v1)): without any of them it fails with
`console-start-unmanaged`, and a missing or invalid capability for that session fails with
`coordination-unauthorized`.

It sends `agent`, the absolute `cwd` (default: the current directory), and the optional `title`, prompt
(`--prompt`, `--prompt-file`, or `--prompt-stdin`), `--agent-arg` values (for example a model),
`--agent-profile` as `agent_profile`, and `--account` as `account` for Codex, Claude or a fresh agy start.
Only the destination resolves an agy nickname. An unsupported agent fails with
`console-start-account-unsupported`. The target daemon advertises this field as
`data.capabilities.session_account_field: true` in `GET /sessions`; consumers use this
capability to select the request contract during a mixed-version rollout. Previous
provider-specific account keys remain accepted inbound until nils-cli#3468. `--id`, `--tmux-bin`, `--agent-bin`, `--paste-delay-ms`, and
`--coordination-mode` conflict with `--via-console`, because Agent Console assigns the session id and the
target daemon owns the launch.

For a fresh agy start, `--model ID` overrides the caller's `AGENT_SESSION_AGY_MODEL` with or
without `--account`. The CLI sends `session.launch_env.AGENT_SESSION_AGY_MODEL` before
the relay computes the operation fingerprint. A missing or different switch echo returns
`launch-env-unconfirmed`. Reusing the operation ID with a different model returns
`console-start-operation-conflict`. The destination checks
[model and quota admission](serve-session-create-v1.md#session-creation).

`--replaces ID` sends the exact full ID as the optional string
`session.replaces`. Omit the member when unused. The destination applies
[replacement admission](serve-session-create-v1.md#active-session-capacity-refusal)
in its own state root. Console checks that the caller may access the named
session. Invalid values, including `null` and empty strings, fail with HTTP 400
before relay. The caller closes the old session after cutover.

Both managed and service operations include `replaces` in the request
fingerprint. Replaying the same operation returns its recorded result.
Changing the ID conflicts. Omit the flag with `--reconcile`. A confirmed
`session-capacity-exceeded` reconciles as `not_created` with the actual
`active_sessions`, configured `max_active_sessions` and `unknown_sessions`.

Deploy agent-session on relays and destinations, then
[Console support](https://github.com/sympoies/salon/issues/1308), before
enabling callers. An older destination ignores the field and enforces its
ordinary limit. Older relays reject the service member. An older Console
drops the managed member and rejects the service member with HTTP 400
`invalid-request`.

`--no-parent`, `--program`, `--issue`, and `--no-inherit-work` reach the daemon as `no_parent` (boolean)
and `work` (`{"program", "issues", "inherit"}`, references as JSON objects); see [Session lineage and
work v1](session-lineage-work-v2.md#console-starts).
`--no-parent` makes a new lineage root; `origin.parent` still records the authenticated caller
as launch provenance. It does not imply an authenticated lineage parent.

`--title` supplies the initial title. The default `--title-mode auto` allows generated topics
to replace it, including after a provider resume. Use `--title-mode pinned` to retain the supplied
title; see [Session display metadata](session-display-metadata-v1.md).

As with federated messaging, the CLI reads the private
`coordination/daemon-endpoint.json` and calls its own daemon at
`POST /sessions/{id}/console-start/v1` with the current session capability. It
never reads relay secrets. The daemon authenticates the exact current
incarnation, then calls `POST {AGENT_SESSION_RELAY_URL}/api/coordination/sessions/v1`
with the relay token as bearer. The daemon sets both the
`X-Agent-Session-Operation-Id` header and `session.request_id` in the body
to the same UUIDv7. The aggregator forwards the key unchanged to the
destination, including when the caller selects an account or profile.

```json
{
  "source_session_id": "caller",
  "source_incarnation": "caller launch UUID",
  "machine": "optional target machine",
  "session": {"request_id": "01976f8a-5581-7a46-937d-000000000001",
              "agent": "claude", "cwd": "/abs/path", "title": "...", "prompt": "...",
              "lineage": {"…": "…"}, "work": {"…": "…"}}
}
```

Every JSON object in an ordinary Console start request must use unique member
names. A duplicate at any depth returns HTTP 400 with
`console-create-invalid-body` before any relay request.

The daemon route accepts `operation_id` (a canonical UUIDv7, optional),
`machine` (a nonempty string, optional),
`no_parent` (a boolean, optional), `work` (optional), and a `session` object;
anything else fails with `console-start-invalid` (HTTP 400) before any network
call. The daemon computes the child's `lineage` and resolved `work` from the
caller's record and sets them in `session`, replacing any the caller supplied
([Session lineage and work v1](session-lineage-work-v2.md#console-starts)). Neither the route nor the aggregator request has a
field that names an owner: the aggregator takes the owner from the caller's
exact Console grant. With federation unconfigured the route fails with
`console-start-disabled` (HTTP 409).

[Attested Console creation](console-attested-create-v1.md) defines the
explicit `attest_role: true` extension for authorized fresh roots, including
relay capability discovery and an explicit session ID.

[Console succession stop](console-succession-stop-v1.md) defines the
same-owner delegation and terminal receipt for stopping an acknowledged
predecessor in a regular start succession.

The CLI's `--operation-id` has the same canonical UUIDv7 requirement; a UUID of another version
or a malformed ID fails with `console-start-invalid` and a UUIDv7 diagnostic. A valid ID with
session fields creates or reconciles the identical submission without another launch;
changed fields return `console-start-operation-conflict`. An explicit lookup sends only
`operation_id` and `reconcile: true`; see [operation diagnostics and reconciliation](coordination-runtime-v1.md#operation-diagnostics-and-reconciliation).

Notice starts add optional `notice_kind`, `notice_source`, and `notice_id` to
`session`, alongside the already encoded `prompt`. Both managed-session and
admitted-service starts forward these fields to the target create handler.
Omitting them is a valid ordinary start. The target writes the private Claude
launch receipt and returns `session.launch_notice` as `written`, `not-requested`,
or `unavailable`; see [initial prompt notices](session-notices-v1.md).
Upgrade target daemons first: a preceding-release target ignores the notice
fields, so it creates the session without the launch receipt or outcome field.
The edge must forward the notice fields and return `session.launch_notice`;
the coordinated edge change is [salon#406](https://github.com/sympoies/salon/issues/406).

On success the daemon answers HTTP 201 with `{"schema_version": "agent-session.console-start.v1",
"machine", "session"}`, where `machine` is the requested machine or the daemon's own and `session` is the
aggregator's public projection of the created session, including its `id`. The CLI wraps it as
`cli.agent-session.console-start.v1`. An aggregator failure keeps its code and a bounded single-line
message when both have a safe shape: `ownership-unknown`, `machine-forbidden`, and
`session-incarnation-conflict` use the data exit class, and `invalid-request` and
`request-too-large` the usage class. An unsafe or missing `request-too-large` message falls back to
generic request-size wording; it never invents a byte limit.

An aggregator 401, a network failure, an unreadable body, or an unsafe code fails with
`console-start-unavailable` (HTTP 502). The request timeout is 120 seconds, because a create that pastes
a prompt or selects an account can take the target daemon over a minute. No lock is held across the
network call.

`console-start-unavailable` includes bounded `failure_stage` and
`failure_cause` values plus typed `retryable`, `next_action`, and `recovery`
details. A retry is safe only when `recovery.safe_to_retry` is true. Definite
pre-create failures may permit retry; an aggregator authentication rejection is
safe to repeat after configuration is repaired but is not itself retryable.
Transport failures, unreadable responses, and unconfirmed create results are
not safe to retry: inspect Console for the child before submitting again.
A target `start-failed` error preserves its allowlisted startup reason, exit
code, bounded redacted diagnostic, retained session ID, and cleanup/retry policy.
The `--via-console` client preserves only recognized failure fields and treats
missing or malformed details as unsafe.

### Created with errors

When the aggregator or target daemon reports a safe-shaped `details.created_session_id`
with any error, the session exists, so the result never reads as "not started". The
failure keeps its own `code`; `--via-console` additionally sets
`details.outcome: created_with_errors`, `details.created_session_id`,
`details.safe_to_retry: false`, a message that names the session, and exit code 20.
Exit 20 is used by no other start failure. Failures before creation keep their codes,
details, and exit classes, and carry no `created_session_id` or `outcome`.

The operation receipt records the failing code with the session. Reconciling or
resubmitting the same `--operation-id` never creates a second session: reconcile reports
`reconciliation.state: created_with_errors` with `failure_code` and `session.id`, and an
exact resubmission repeats the exit-20 failure with the same session ID. The daemon records
only failures it observes, including `launch-env-unconfirmed` when the created session
does not echo the requested launch environment. The client alone checks
`title-mode-unconfirmed`, so in that case the receipt and `--reconcile` report
`created` while the start itself exits 20 with the same session ID.
If the daemon cannot record the outcome, the start still fails as created with errors
(exit 20) with the session ID, but no receipt exists to reconcile against. Adopt or delete the
named session directly.

### Operation diagnostics and reconciliation

See [Operation diagnostics and reconciliation](coordination-runtime-v1.md#operation-diagnostics-and-reconciliation).

## Service Console starts v1

An explicitly admitted deterministic service can start a Console-owned root session for an owner
without a model turn and without another session's runtime credential. This is a separate authority
from managed-session starts, scoped worker delegations and mailbox service submission; none of them
grants it, and it grants none of them.

```bash
agent-session start --via-console --service ID --service-generation GENERATION \
  --credential-file FILE --owner OWNER --machine MACHINE --expires-at TIMESTAMP \
  --operation-id UUIDV7 --agent claude --cwd /abs/path [--title ...] [--prompt-file FILE] --format json
agent-session start --via-console --service ID --service-generation GENERATION \
  --credential-file FILE --owner OWNER --operation-id UUIDV7 --reconcile --format json
```

`--service` requires `--via-console`, `--service-generation`, `--credential-file` and `--owner`, and
conflicts with `--resume`. The root accepts `--no-parent`, `--role`, `--program`, `--issue` and
`--no-inherit-work` with the same validation as a direct start.
`--machine` and `--expires-at` are required to create and are refused with `--reconcile`. The other
session options are those of [Owned child sessions v1](#owned-child-sessions-v1). The credential is
read from a private file, never from argv or the environment.

### Admission

`serve --console-start-services-file FILE` (fallback `AGENT_SESSION_CONSOLE_START_SERVICES_FILE`)
references a private regular file (mode `0600`, one link, at most 32 KiB), re-read on every request.
Omission disables service starts. It is separate from the mailbox service document:

```json
{
  "schema_version": "agent-session.console-start-services.v1",
  "services": [
    {
      "service_id": "integration",
      "service_generation": "generation-1",
      "credential_file": "/absolute/private/integration.credential",
      "owners": ["owner-a"],
      "machines": ["host-a"],
      "max_lifetime_seconds": 3600
    }
  ]
}
```

IDs, generations and owners are 1-128 ASCII letters, digits, `-`, `_` or `.`; machine names are 1-128
printable ASCII characters without spaces. At most 32
services are admitted, with unique IDs; each lists 1-64 owners and 1-64 machines, and
`max_lifetime_seconds` is 1-86400. The credential file holds a 32-256 byte printable ASCII token and
must differ from the operator bearer, the federation relay and ingress tokens, and every mailbox
service credential.

### Route and authorization

`POST /coordination/services/console-start/v1` accepts only a direct loopback peer, with the service
credential as the bearer, at most 8 concurrent starts, a 5-second body read and a 2 MiB body. The
body rejects unknown members:

```json
{
  "service_id": "integration", "service_generation": "generation-1", "owner": "owner-a",
  "operation_id": "UUIDv7", "machine": "host-a", "expires_at": "2030-01-01T00:10:00Z",
  "no_parent": true, "role": "coordinator",
  "work": {"issues": [{"provider": "github", "repository": "example/project", "number": 42}]},
  "session": {"agent": "claude", "cwd": "/abs/path", "title": "...", "prompt": "..."}
}
```

`session` may set only `agent`, `cwd`, `workspace`, `launch_env`, `title_mode`, `title`, `prompt`,
`agent_args`, `agent_profile`, `account` and `replaces`. For service starts,
`--replaces ID` uses the same optional `session.replaces` string, admission and
operation rules as [managed starts](#owned-child-sessions-v1). The service
route rejects malformed IDs with HTTP 400 `console-start-service-invalid`.
The daemon sets the lineage, with
`starter {"kind": "console", "via": "console"}`, `opener: null`, no forge context and no origin
parent. Optional `no_parent`, `role`, and `work` use the direct start validation; work resolves
without a parent.

- Without `parent`, the session is a root.
- With `parent` (`{machine, session_id, session_created_at}` and an optional
  `session_incarnation`), the session starts under that parent. The service is an operator-level
  principal, so it may name any parent. On the CLI, `start --via-console --service ... --parent
  SESSION` names it, with `--parent-machine` and `--parent-created-at` for a remote parent.
- `parent` with `no_parent: true` is `console-start-service-invalid`; a malformed reference is
  `lineage-invalid`.
- A parent this daemon holds must not already be 64 deep (`lineage-depth-exceeded`), checked
  before any receipt or network call. A parent on another machine counts as a root here.
- The replay fingerprint includes `parent` only when the request names one.

A reconcile body is exactly `service_id`, `service_generation`, `owner`, `operation_id` and
`reconcile: true`.

A request is authorized only when, in this order and before any receipt or network call, the body is
a closed request; the service ID, generation and credential match one admitted entry; `owner` is in
its `owners`; `machine` is in its `machines`; and `expires_at` is in the future and within
`max_lifetime_seconds`. With federation unconfigured the route fails with `console-start-disabled`.
Owner resolution stays with the aggregator.

| Code | Class | HTTP | Cause | Safe to retry? |
| --- | --- | --- | --- | --- |
| `console-start-busy` | unavailable/69 | 503 | All start workers are occupied; no operation, session, or runtime is created. | Yes; retry the same request. |
| `console-start-service-unauthorized` | data/65 | 401 | disabled, missing or invalid admission, unknown service or generation, wrong or shared credential, non-loopback peer, or a session capability | Yes after admission is fixed; this request created nothing. |
| `console-start-service-owner-denied` | data/65 | 422 | `owner` not admitted for the service | Yes after admission is fixed; this request created nothing. |
| `console-start-service-target-denied` | data/65 | 422 | `machine` not admitted for the service | Yes after admission is fixed; this request created nothing. |
| `console-start-service-expired` | data/65 | 422 | `expires_at` past or beyond the admitted lifetime | Yes with a valid expiry; this request created nothing. |
| `console-start-service-invalid` | usage/64 | 400 | unknown or missing member, forbidden `session` member, malformed selector, UUIDv7 or timestamp | Yes after correcting the request; this request created nothing. |
| `console-start-disabled` | runtime/1 | 409 | Federation is not configured. | Yes after configuration is fixed; this request created nothing. |
| `console-start-operation-conflict` | usage/64 | 400 | The operation ID is bound to another request. | Do not submit a different request under this ID; reconcile the original operation. |
| `console-start-operation-not-found` | usage/64 | 400 | No matching operation is available to reconcile. | Reconciliation is read-only; inspect the operation before creating a new one. |
| `console-start-operation-expired` | usage/64 | 400 | The operation ID expired or its receipt was evicted. | No; inspect Console for the earlier child before using a fresh ID. |
| `console-start-unavailable` | runtime/1 | 502 | The start answer could not be confirmed; `created_session_id` identifies a known creation when available. | No; reconcile the operation before retrying. |
| `create-outcome-unknown` | runtime/1 | 502 | Upstream cannot establish whether creation happened and supplies no valid created ID. | No; reconcile the operation; absence of candidates does not prove no creation. |

Refusals are content-free: they never echo paths, credentials, prompts or upstream text, and the
unauthorized code does not say which check failed. For other forwarded failures, use the operation
receipt and its `safe_to_retry` value; if the outcome cannot be established, reconcile before retrying.
The CLI can also emit `console-start-unavailable` before contacting the daemon; its typed
`recovery.safe_to_retry` field distinguishes definite pre-dispatch failures from unknown outcomes.

### Aggregator contract

The daemon creates with `POST {AGENT_SESSION_RELAY_URL}/api/coordination/sessions/v1`, the relay
token as bearer and the same UUIDv7 in `X-Agent-Session-Operation-Id` and
`session.request_id`. The aggregator must preserve the key when forwarding the
session. The service request omits `source_session_id` and `source_incarnation`.

```json
{
  "source_service_id": "integration", "source_service_generation": "generation-1",
  "owner": "owner-a", "machine": "host-a",
  "session": {"request_id": "01976f8a-5581-7a46-937d-000000000002",
              "agent": "claude", "cwd": "/abs/path", "lineage": {"…": "…"}}
}
```

An uncertain operation is reconciled with one read,
`GET {AGENT_SESSION_RELAY_URL}/api/coordination/board/v1?source_service_id=ID&source_service_generation=GENERATION&owner=OWNER&machine=MACHINE`,
and a candidate is reported only when its record has `machine`, a `lineage` object whose `parent`
is null (a record without `lineage` is not a root) and `console_owner` equal to the request. The relay
must bind the selectors and `owner` to the authenticated machine's explicit service admission before
it creates or returns anything.

The aggregator's answer is mapped as for session-scoped starts, and there is no fallback to the
session-scoped call:

- An unadmitted service, owner or target is answered with `console-start-service-unauthorized`,
  `console-start-service-owner-denied` or `console-start-service-target-denied`.
- Any typed usage- or data-class aggregator code, including those and a rejection of the request
  shape such as `invalid-request`, is forwarded with its own code and records the operation
  `not_created` with `safe_to_retry: true`.
- A missing or unreadable answer is `console-start-unavailable`; it leaves the operation
  `ambiguous`, to be reconciled. An upstream `create-outcome-unknown` without a known created ID
  also remains ambiguous.
- For upstream `console-start-unavailable` and `create-outcome-unknown` errors, the daemon checks
  `error.details.created_session_id`. Only HTTP 502 with code `create-outcome-unknown` also accepts
  `error.session_id`. For that response, either key may be omitted. If both are present, both must
  contain the same valid ID. Conflicting IDs or a malformed value (including explicit `null`) in
  either field leave the operation ambiguous.
- With a known created ID on either error, the daemon returns `console-start-unavailable` with that
  ID and records `created`. Only the bounded ID is retained. Creation evidence does not attest
  provider readiness.

### Receipt and idempotency

The operation receipt store of [Owned child sessions v1](#owned-child-sessions-v1) records the
service principal and owner. Its key is the service machine, service ID and operation ID, so a
reconcile survives a generation rotation; the submitting generation is recorded. A receipt belongs to
the owner it was started for: reconciling it under another owner is `console-start-operation-not-found`.

- The first request stores an `ambiguous` receipt under the store lock, then makes at most one
  aggregator create call.
- A retry must resend the identical request, including `expires_at`: the fingerprint covers `owner`,
  `machine`, `expires_at`, `session`, `no_parent`, `role` and `work`, and not the operation ID or the service generation. A
  different request under the same operation ID fails `console-start-operation-conflict`.
- Repeating the request returns the stored outcome and never posts again, including after `expires_at`
  has passed; expiry is checked only for an operation with no receipt. An `ambiguous` repeat returns
  the reconciliation, never a second create.
- `--reconcile` is read-only and never adopts a candidate.

Every success, replay and reconciliation carries `receipt`:

```json
{
  "schema_version": "agent-session.console-start-service-receipt.v1",
  "service_id": "integration", "service_generation": "generation-1", "owner": "owner-a",
  "machine": "host-a", "operation_id": "UUIDv7",
  "state": "created", "safe_to_retry": false,
  "identity": {"no_parent": true, "parent": null, "role": "coordinator", "work": {"program": null, "issues": [{"provider": "github", "repository": "example/project", "number": 42}], "inherited": false}},
  "session": {"id": "...", "agent": "claude", "session_incarnation": "..."}
}
```

`state` is `created`, `ambiguous`, `not_created` or `start_failed`; `session` is `null` until known.
A consumer keeps its previous session unless `state` is `created` with a session ID, and rebinds its
route only then. Operation diagnostics and the 7-day receipt retention are those of
[Operation diagnostics and reconciliation](coordination-runtime-v1.md#operation-diagnostics-and-reconciliation).

### Recovering a lost start response

Generate and retain a UUIDv7 `operation_id` **before** submitting a service start. After a timeout,
disconnect, or a warning that the session was created, use the same service ID, admitted generation,
owner and operation ID against the same relaying daemon:

```sh
agent-session start --via-console --service integration --service-generation generation-1 \
  --credential-file FILE --owner owner-a --operation-id UUIDV7 --reconcile --format json
```

The HTTP equivalent is `POST /coordination/services/console-start/v1` with the service bearer and
exactly this body; despite the POST method, reconciliation performs only reads:

```json
{
  "service_id": "integration", "service_generation": "generation-1", "owner": "owner-a",
  "operation_id": "UUIDv7", "reconcile": true
}
```

The lookup reuses the existing operation receipt; it never starts a session, resubmits a create,
cleans up a child, or adopts a board candidate. It survives daemon restart within receipt retention.
The start error's `details.operation_id` and `hint` point to this lookup. For a known creation,
`details.created_session_id` also names the child directly, and the lookup reads its retained receipt
without an aggregator call. Every successful start also returns `operation_id` and `receipt`.

| Lookup result | Creation evidence | Retry safety |
| --- | --- | --- |
| `receipt.state: created` | `receipt.session.id` and top-level `session.id` are the exact created child. | Do not create again; inspect the identified session if its start answer was unavailable. |
| `receipt.state: not_created` | The service recorded a definitive refusal before creation. | Follow `receipt.safe_to_retry`; when true, a deliberate new start may use a fresh UUIDv7 and current expiry. Reusing this ID only replays its receipt. |
| `receipt.state: ambiguous` | Unknown or still in flight; `session` is null. Board candidates are suggestions, not proof. | `safe_to_retry: false`; never infer not-created from an empty or unavailable scan. |
| `receipt.state: start_failed` | Creation and a startup failure were recorded; the receipt names the child. | Follow its typed failure and `safe_to_retry`; do not treat it as a missing creation. |

A created child whose start also failed keeps `receipt.state: created`; the lookup's
`reconciliation.state` is then `created_with_errors` and `reconciliation.failure_code` names the
failing step. `failure_code` appears only under `reconciliation`, never in `receipt`, so a consumer
rebinds on `receipt.state` and `session.id` and reads `reconciliation` for the failure.

`console-start-operation-not-found` and `console-start-operation-expired` are lookup failures,
not definitive not-created results. They do not authorize a fresh start: receipts may be absent or
past their retention fence. Reconcile while the receipt is retained (seven days), and retain the
returned child identity. A genuinely unreadable upstream result can remain unknown; the service
does not guess an ID from titles or board candidates.

## Service-origin submission

See [Service-origin submission](coordination-federation-v1.md#service-origin-submission).

## Message categories and recipient forwarding

See [Message categories and recipient forwarding](coordination-federation-v1.md#message-categories-and-recipient-forwarding).

### Mixed-version rollout

See [Mixed-version rollout](coordination-federation-v1.md#mixed-version-rollout).

## Scoped worker delegations

[Scoped worker delegation v1](scoped-worker-delegation-v1.md) defines a separate
private credential for supervised workers. Only console-start and message-send
admission accept it, and enforce its operation/recipient scope, expiry, and the
current delegating incarnation. Ordinary runtime capabilities retain their
existing authority.
