# Codex approval answers via app-server — design

Status: proposed design; documentation only. This is the design spike for
[#3584](https://github.com/sympoies/nils-cli/issues/3584), listed as later
Codex work under [Session runtime v1](session-runtime-v1.md). It neither
changes the metadata-only proxy contract nor authorizes implementation, a
rollout, issue closure or live probes. Ownership: crate-local design record in
the existing specs location.

## Evidence basis

Audit date: 2026-12-17. Source is pinned to main
[`8fc7e6685`](https://github.com/sympoies/nils-cli/tree/8fc7e6685). No new live
provider probe was run for this design. Provider facts are inherited from the
repository's existing evidence: the #3585 spike of 2026-11-12 against
`codex-cli` 0.162.1 ([Session runtime v1](session-runtime-v1.md)) and the Codex
support matrix in
[provider turn signal evidence](../provider-turn-signal-evidence.md). Source
facts come from the pinned tree: the per-session proxy in
`crates/agent-session/src/codex_app_server.rs` and its projection modules, the
activity ingestion in `crates/agent-session/src/activity.rs`, and the Claude
permission route in `crates/agent-session/src/serve/permission.rs`.

Labels follow the runtime document:

- **[F]** fact: measured in an existing spike, quoted from provider documents,
  or read from the pinned source.
- **[I]** inference: reasoned from facts.
- **[N]** not measured.

Unlabeled sentences are requirements or design decisions, not provider claims.

## Current state

All items are **[F]** from the pinned tree or the existing evidence.

1. A managed Codex session starts a session-owned `codex app-server` child and
   a visible TUI attached with `--remote` through a private proxy: a
   metadata-projecting Unix WebSocket bridge in a separate per-session process.
   The bridge observes the exact TUI connection and forwards its frames
   unchanged; bounded background projection retains no message content; any
   projection gap launch-fences the runtime without closing the TUI.
2. The proxy admits observation of `item/commandExecution/requestApproval`,
   `item/fileChange/requestApproval`, `item/permissions/requestApproval`
   (kind `approval`), `item/tool/requestUserInput` when blocking (kind
   `clarification`), and `mcpServer/elicitation/request` (kind `clarification`
   or `authentication`). It clears only the same typed request id on
   `serverRequest/resolved`.
3. An approval request is a server-to-client JSON-RPC request carrying the
   app-server's request id, issued on the TUI connection. The TUI answers it
   with a JSON-RPC response on that same connection. Whether the app-server
   also issues these requests on the daemon's separate control connection, or
   accepts an answer there, is **[N]** (probe gate P2).
4. The proxy process holds a bounded in-memory pending table mapping each
   observed typed request id to a fresh agent-session-generated UUID token.
   The token, not the raw id, crosses into daemon activity ingestion, where it
   is SHA-256 projected again before persistence. The raw id and the UUID both
   stay proxy-private; the activity snapshot, journal, replay index and public
   state carry only the projection. Sequential provider id reuse remains exact.
5. The projected pending count drives the `needs_input` phase; each exact
   `serverRequest/resolved` clears one occurrence.
6. Protocol attention authority is selected only when the runtime advertises
   the audited exact-attention and source-guard capabilities on an audited
   version (0.144.1, 0.144.3, 0.162.1); otherwise the runtime keeps hook
   authority. A raw or degraded Codex runtime has no proxy at all.
7. The proxy already authors JSON-RPC frames that were not on the wire before
   it: `-32001` busy rejections to the TUI (turn serialization, account fence,
   manual-marker authority) and, for oversized containment, an error response
   upstream so the app-server is not left waiting. "Forwards frames unchanged"
   is therefore already bounded to forwarded frames; self-authored frames are
   an existing, narrow exception.
8. The daemon holds a second control connection for usage reads and
   continuation submission; prompts over it never touch the pane. The daemon
   does not hold the pending attention table or the raw request ids.
9. A remote client can answer a Codex approval dialog today only with blind
   keystrokes: keys-only `POST /sessions/{id}/send` or attach input frames
   while the phase is `needs_input`. Those writes reach the pane; they carry
   no correlation to the exact request occurrence, no receipt and no answer
   audit. The blocked-input refusal is documented as a safety default, not an
   authorization boundary. A human at the TUI can always answer with keys.
10. The single-writer rule makes the app-server the sole writer; the TUI and
    control-channel clients are views of it. Pending approvals are cancelled
    when the writer's input closes.
11. The implemented Claude permission-answer contract (#3687) is the working
    precedent: one operator-authenticated inventory and answer surface, strict
    bodies, receipt honesty (`delivered_to_hook`, never tool execution or a
    provider acknowledgement), typed refusal codes, a reviewed version fence,
    no automatic approval policy, and attention settled only by a correlated
    result or turn lifecycle.

## Problem

Remote clients cannot answer a Codex approval with exact request correlation,
a receipt or an audit record. Keystroke answers are blind and uncorrelated;
the structured path would make the per-session proxy an answerer, which
conflicts with the metadata-only principle as written and creates two possible
answerers, the proxy and the TUI.

## Design

### Single-answerer model

The proxy owns one answer slot per pending approval occurrence, and the slot
mediates both answerers. The app-server remains the single writer; the proxy
answers on the TUI connection's path, so no second process resumes the thread
and the single-writer rule is preserved.

| Rule | Requirement |
| --- | --- |
| Slot ownership | The proxy MUST own the answer slot for each observed approval occurrence; it is the only holder of the raw request id and the only process that can inject the response. |
| At most one answer | The proxy MUST inject at most one response per occurrence and MUST NOT inject after the slot is cleared, resolved, or already answered. |
| TUI answer first | The proxy MUST clear the slot when it observes the TUI's own response frame for the raw id, before forwarding that frame. A later remote answer then fails with `permission-request-gone`. |
| Remote answer | A remote answer MUST be revalidated at injection time (live slot, approval kind, current incarnation, closed-set decision, single-flight) and MUST be decision-only. |
| Race | Arbitration is atomic per occurrence and covers both orders. TUI first: the observed TUI response frame clears the slot synchronously before forwarding, so a later injected answer fails with `permission-request-gone`. Remote first: the injection clears the slot, and a TUI response frame that crosses later is contained by the late-response rule below. Whether the app-server settles on the first arriving response and how it treats a duplicate are provider behavior **[N]**, unmeasured until probe gates P1 and P5 verify them; whatever it is, the proxy MUST contain the anomaly exactly as it contains oversized frames and MUST NOT let it tear down a healthy TUI connection. |
| Late TUI response | A TUI response frame whose raw id maps to a cleared slot (answered, resolved, or cancelled) and that was not re-armed by a newly observed occurrence MUST be withheld: the proxy MUST NOT forward it as an ordinary frame, MUST NOT tear down a healthy TUI connection, and records the containment event content-free. The TUI wire carries only the raw provider id, never the agent-session token, so slot state is the only arbitration signal. A frame whose id was cleared and re-armed by a newly observed occurrence is wire-indistinguishable from a response to the live occurrence: forwarding it can deliver a stale decision to the live occurrence (a remote deny settles A, B reuses the raw id, and a delayed TUI allow for A lands on B), and withholding every such frame blocks the live occurrence's legitimate TUI answer. Withholding therefore resolves only the not-re-armed case. The answer path MUST require either a distinguishable occurrence boundary on the TUI response wire or a provider no-reuse guarantee while stale frames are possible; both are provider behavior **[N]**, probe gate P5 measures them, and a version where neither holds stays outside the verified answer subset, where the fence refuses the answer path up front. |
| Told how | The TUI receives no new signal: its dialog is expected to settle from the protocol exactly as it does when a human answers, because settlement is the only shared truth; that dismissal behavior is **[N]** until probe gate P5 verifies it. The remote client learns from the receipt; the activity projection settles on the exact `serverRequest/resolved`, as today. A synthetic "answered remotely" notice would be a provider-side feature and is **[N]**. |
| No replay | An answer with no observed settlement is never replayed to a new occurrence; a later occurrence has a fresh token. |

The residual window is not bounded by one select-loop iteration: a TUI
response can cross the proxy arbitrarily late, after settlement propagation or
while a human answers a dialog the TUI still shows. The cleared-slot state is
the single arbitration signal for both orders; P1 and P5 measure what the
app-server does with duplicates and with late frames, and whether a cleared id
can be reused while its stale frames are still possible.

### Required change to the metadata-only proxy contract

The principle as written says the bridge forwards frames unchanged and
retains no message content. The required change narrows, not abandons, it:

1. The proxy MAY author one additional frame class: a JSON-RPC response to an
   approval request it observed as pending, on the TUI connection, carrying
   only the allow or deny decision. This extends the existing self-authored
   exception (busy rejections, oversized containment) from failures to one
   decision response.
2. The proxy MUST NOT modify a request's params, answer a request it did not
   observe as pending, answer clarification or elicitation occurrences, retain
   or project request content, or persist the raw id outside the process.
3. The proxy MAY withhold one additional frame class: a TUI response frame
   whose raw id maps to a cleared answer slot, as the late-response rule in
   the single-answerer model requires. Withholding is containment, not
   authorship; every other TUI frame is forwarded unchanged. A frame for a
   cleared-and-re-armed slot is not resolvable by withholding or forwarding;
   the version fence gates it, so the ambiguity never arises on a version in
   the verified answer subset.
4. The content-free projection, the fail-closed unhealthy marker and the
   bounded pending table are unchanged; the answer path is unavailable while
   attention authority is unhealthy or unknown.
5. The daemon-to-proxy contract changes: the private channel (below) carries
   authorized `{incarnation, token, decision}` operations and read-only
   inventory queries. It never carries raw provider ids, because the daemon
   does not hold them.

Spec documents that must change when this is implemented (not changed by this
design note): [Session runtime v1](session-runtime-v1.md) (the Codex approval
answer cell and an answer-contract subsection),
[Serve terminal transport v1](serve-terminal-v1.md) (the blocked-input table
note for Codex approvals), [Serve API v1](serve-api-v1.md) (the route table's
canonical contract pointer), and
[provider turn signal evidence](../provider-turn-signal-evidence.md) (the
metadata-only statement plus probe results). This note becomes the canonical
contract on adoption.

### Daemon-to-proxy channel

The UUID token and the raw id exist only in the proxy process, so both the
inventory read and the answer write go to the live proxy over one private
per-runtime channel.

| Property | Requirement |
| --- | --- |
| Location | A private Unix socket in the session directory, mode `0600`, `O_NOFOLLOW`, unlinked on proxy exit like the existing TUI proxy socket. The path is advertised through a live-lock marker file, as the idle-retirement capability already does. |
| Authority | The channel proves liveness and incarnation only. Operator authority is established at the HTTP route or CLI before the daemon touches it; the channel itself grants nothing. |
| Operations | Read: list pending answerable occurrences. Write: one answer attempt. Both are revalidated by the proxy under its own locks at handling time, mirroring the Claude rule that an answer is checked again immediately before delivery. |
| Content | The channel never carries raw provider ids. The proxy projects thread and turn identifiers before returning them, exactly as activity ingestion does; the only occurrence identifier that crosses is the agent-session-generated token. |
| Failure | A dead marker, a missing socket or a generation mismatch fails closed with `codex-approval-answer-unavailable`; there is no fallback path and no buffering of answers across a proxy restart. |

Alternative considered: the daemon answering on its own control connection.
Rejected for the first slice: the app-server's cross-connection acceptance is
**[N]** (P2), and a daemon-side answer would bypass the slot mediation and
recreate two unmediated answerers. If P2 shows the app-server also issues
these requests on the control connection, the design still keeps one answer
point, the proxy, because the slot model lives there.

### Public API surface

Reuse the existing operator-authenticated permissions surface; add no new
route literal.

- `GET /sessions/{id}/permissions`: for a Codex runtime with protocol
  attention authority, the daemon reads the live proxy and returns the pending
  approval occurrences: `{ "request_id": "<uuid token>", "kind": "approval",
  "thread": "<projected>", "turn": "<projected>" }`, bounded and content-free.
  Claude sessions keep today's hook-derived inventory unchanged. A runtime
  without the answer path returns the typed unsupported/unavailable codes
  rather than an empty list, so an empty list never masquerades as "nothing
  pending" on an unanswerable runtime.
- `POST /sessions/{id}/permissions`: strict body
  `{ "request_id": "<uuid token>", "decision": "allow" | "deny" }`. There is
  no `call_id`: the Codex occurrence token is the whole correlation, and
  `call_id` stays Claude-hook-specific. A body carrying `call_id` on a Codex
  session, or an unknown field, is a usage error; the two providers never
  share one accepted shape.
- Receipt on success: `{ "outcome": "answered", "session_id",
  "session_incarnation", "request_id" }`, where `answered` means the response
  was written upstream and the exact `serverRequest/resolved` was observed
  within the bounded wait. The receipt never claims tool execution or a
  provider acknowledgement beyond that settlement, mirroring the Claude
  receipt's honesty rule.
- CLI mirror: the existing `permission list` / `permission answer` commands
  dispatch by the session's provider and authority; the local OS owner keeps
  the CLI path, as for Claude.
- The answer never touches the pane: no keystrokes, so the blocked-input
  refusals on `/send` do not apply, and the keys-only path stays an
  independent human-facing option (open question O3).

Proposed refusal vocabulary, following the existing per-route code style
(`codex-interrupt-*`, `permission-*`); exact statuses are settled with the
implementation's route table:

| Code | Condition |
| --- | --- |
| `codex-approval-answer-unsupported` | Not a managed app-server runtime, hook attention authority, or a version or method outside the verified answer subset. |
| `codex-approval-answer-unavailable` | The proxy channel is not live, or the generation no longer matches. |
| `permission-request-gone` | The occurrence is no longer pending: the TUI answered, it resolved, expired, was cancelled with the writer, or the runtime was replaced. Shared code, shared meaning. |
| `permission-answer-in-flight` | A prior injection for the same occurrence is unconfirmed; a second is refused until it settles or the generation ends. |
| `codex-approval-resolution-unknown` | The response was written but no exact settlement was observed within the bounded wait. Never replayed; recovery is pane/activity observation, as for `codex-interrupt-outcome-unknown`. |
| `session-incarnation-conflict` | Shared code: the runtime was replaced mid-attempt. |

### Authorization model

- HTTP: the daemon operator bearer only. The session capability, mailbox
  credentials and federation tokens cannot authorize the operation, exactly as
  the Claude route states. The bearer remains machine-operator authority on a
  trusted single-user host or behind the authenticated edge; the edge injects
  the bearer server-side.
- CLI: the local OS owner, mirroring Claude.
- An answer is decision-only for one observed occurrence. It cannot edit the
  request, save permission rules, widen the approval or sandbox mode, answer a
  different occurrence, or batch.
- There is no automatic approval policy and no policy engine in this design.
  Authorization is possession of the operator credential plus the exact-token
  fence; nothing in the daemon approves on a client's behalf.
- The answer channel proves liveness and incarnation only, never authority.

### Audit record

A bounded private append-only record in the session directory (mode `0600`,
one link, `O_NOFOLLOW`), mirroring the existing private-file rules:

- One row per admitted answer attempt and per unknown outcome: timestamp,
  session id, runtime launch id, occurrence token, decision, outcome
  (`answered` or `codex-approval-resolution-unknown`), and actor kind
  (`http-operator` or `cli-owner`).
- Typed refusals are not journaled: their opaque tokens carry no interpretable
  content, and the typed response already reaches the caller. This keeps the
  record small without losing the answers that matter.
- The record is content-free: no command text, path, diff, question, schema,
  pane text, or raw provider id. The token is agent-session-generated, never
  the app-server's id.
- Lifetime is the session's; explicit session deletion removes it, mirroring
  prompt receipts. It never enters the activity snapshot, journal, replay
  index or HTTP responses beyond the receipt.

Placement decision: a new private record, not the lifecycle journal, whose
scope is lifecycle operations (create, resume, delete, account). The journal
is not extended here.

### Version and authority fence

The answer path requires, and rechecks per attempt:

1. Runtime kind is the managed app-server runtime with a live proxy.
2. Attention authority is `protocol` for that exact runtime generation.
3. The provider version and the requested method are inside the verified
   answer subset. The exact-attention audited set (0.144.1, 0.144.3, 0.162.1)
   is the candidate range only: a version enters the subset only after the
   probe gates P1 to P5 have run successfully on that exact version and both
   allow and deny results have been observed for each of the three
   `item/*/requestApproval` methods on it, because the audited set covers
   observation, not answers; a successful P5 also establishes the no-reuse
   guarantee or the distinguishable occurrence boundary the late-response
   rule requires. Unverified combinations are refused with
   `codex-approval-answer-unsupported`. The response result shape is pinned
   from the audited protocol schema at that audit; widening the subset
   requires a reviewed permission-contract audit, as the Claude fence states.
4. Attention authority is not unhealthy or unknown.

A version that never emits the approval requests simply creates no pending
occurrence; a stale token then returns `permission-request-gone`. No special
handling is needed for the "provider version without the needed request"
case: the fence refuses the unanswerable runtime up front, and the token
fence makes the residual case safe.

### Failure modes

| Failure | Behavior |
| --- | --- |
| TUI answered first | The slot was cleared on the observed TUI response frame; the remote answer returns `permission-request-gone`. The TUI path is unchanged and carries no added latency. |
| Race, both in flight | The proxy injected at most once; the audit records the injection and the observed settlement. Whether the app-server settles first-wins and how it treats the duplicate are **[N]** (P1); containment is required whatever it is. |
| Remote answered first, TUI answers late | The slot was cleared by the injection; a late TUI response frame for a not-re-armed id is withheld per the late-response rule, never forwarded, and the TUI connection stays healthy. A frame for a cleared-and-re-armed id is wire-indistinguishable from a response to the live occurrence, so it is gated by the fence: the version must have a verified occurrence boundary or no-reuse guarantee (P5), and without one the answer path is refused up front instead of risking a stale delivery to the re-armed occurrence. |
| Request expired, resolved or cancelled first | `serverRequest/resolved`, the writer close (requirement 6 cancellation), or disappearance clears the slot; a later answer returns `permission-request-gone`. A fresh occurrence has a fresh token, so an old token can never land on it. |
| Provider version without the needed request | No occurrence is ever created; a stale token returns `permission-request-gone`. An unanswerable runtime is refused up front with `codex-approval-answer-unsupported`. |
| Raw or degraded runtime, hook authority, or unhealthy projection | `codex-approval-answer-unsupported`; the answer path fails closed and never falls back to keystrokes. |
| Proxy crash or restart with an answer pending | Tokens and slots die with the generation; there is no cross-generation replay. The channel marker fails closed; the client re-lists and sees the new generation's occurrences, if any. |
| Daemon restart while the proxy lives | In-flight daemon-side authorization state is lost; the client's attempt errors and is not replayed. An already-injected answer still settles through the normal resolution path. The channel is re-discovered from the runtime record and live marker. |
| Injection without observed settlement | `codex-approval-resolution-unknown`; never replayed; recovery is pane/activity observation. The slot stays in-flight for the generation, so a second answer cannot double-inject. |
| Account switch in flight | Unchanged: an approval keeps the turn non-idle, the switch applies at the `waiting` boundary as today, and an answer is a response, not a thread mutation, so it crosses no account or turn gate. |

### Pre-implementation probe gates

The design's wire-level unknowns are the cheapest-probe list that must run on
a disposable session at each candidate version in the audited range and for
each of the three `item/*/requestApproval` methods before production edits,
with per-version and per-method results recorded in the evidence document:

| Gate | Probe | Bounds |
| --- | --- | --- |
| P1 | Answer once through the TUI, then inject a duplicate response on the TUI connection; observe the app-server's reaction and the TUI's health. | The race window, the containment requirement, and whether duplicates are inert. |
| P2 | Confirm approval requests are issued only on the TUI connection and that a cross-connection response is refused. | The answer point and the channel design. |
| P3 | Inject a real answer; measure the settlement delay to `serverRequest/resolved`. | The bounded receipt wait. |
| P4 | Interrupt the turn or close the writer with a pending approval; confirm the observable resolution or disappearance. | That `permission-request-gone` is provable for the expired case. |
| P5 | Inject the answer first, then answer late through the TUI on the same request id with an opposite decision; cover both answer orders, cancellation (writer close or turn interrupt), and a later occurrence reusing the id. Verify no stale response lands on the re-armed occurrence, the re-armed occurrence's legitimate TUI answer still delivers, TUI dismissal behaves as claimed, and the TUI connection stays healthy; establish whether the provider guarantees no id reuse while stale frames are possible or exposes a distinguishable occurrence boundary on the TUI response wire. | The late-response containment across both orders, opposite decisions, cancellation, and typed id reuse, legitimate-answer delivery under reuse, the TUI dismissal claim, and the no-reuse or boundary guarantee the fence requires. |

## Recommendation

**Adopt, gated on probe gates P1 to P5.** Reasons: exact-occurrence answering
closes the correlation gap that blind keystrokes leave; the proxy is the
natural single answer point and already authors JSON-RPC frames; the design
reuses the implemented Claude answer contract's authorization, receipt and
audit patterns instead of inventing new ones; and the single-writer rule plus
content-free projection survive the narrow write-authority extension.

Smallest first slice:

- Allow or deny for the three `item/*/requestApproval` methods only.
- Managed app-server runtimes with protocol attention authority, inside the
  verified subset of the audited version range (per-version, per-method probe
  records).
- The reused permissions route and CLI, operator bearer or local OS owner.
- Content-free private audit record; the proposed typed refusal vocabulary.
- TUI takeover and the keys-only remote path unchanged.

Not in the slice: `item/tool/requestUserInput` and
`mcpServer/elicitation/request` answers (an answer there is content — a
question, a form, a URL — which the projection deliberately retains none of;
they need their own contract); raw-runtime answers; version-range widening;
any automatic approval policy; removing the remote keys-only path (O3).

First-slice acceptance sketch, for the follow-up implementation issue if the
maintainer adopts this design:

1. A pending approval on an audited managed runtime appears in the
   authenticated inventory with a fresh opaque token and no content.
2. An authorized answer returns the `answered` receipt; the TUI dialog
   settles; activity leaves `needs_input` through the existing exact
   resolution path.
3. An answer after a TUI answer or an expiry returns `permission-request-gone`
   and never lands on a later occurrence.
4. An unauthenticated, capability-only, or mailbox-credential answer is
   refused; a wrong-shape body is a usage error.
5. An unanswerable runtime or version returns
   `codex-approval-answer-unsupported` with no keystroke fallback.
6. An injection without observed settlement returns
   `codex-approval-resolution-unknown` and is never replayed.
7. The audit record contains no command text, path, diff or raw provider id.
8. Probe results P1 to P5 are recorded per version and method before
   production edits, and the enabled subset is exactly the verified
   combinations.
9. A late TUI response after a remote answer is contained: no second answer
   reaches the app-server, no stale delivery lands on a later occurrence, and
   a legitimate answer to a re-armed occurrence still delivers.

## Open questions

- **O1.** Duplicate-response and late-TUI-frame provider behavior **[N]**;
  probes P1 and P5 decide the containment detail.
- **O2.** Whether the app-server routes approval requests to the control
  connection **[N]**; probe P2 decides. The design keeps the proxy as the one
  answer point either way.
- **O3.** Maintainer decision: keep the remote keys-only path for approval
  dialogs, as in the first slice, or later refuse remote keys on approval
  attention Claude-style, once a structured answer exists. Tightening removes
  a blind path but shrinks the interactive client's safety valve; the
  recommendation is to keep it in the first slice and revisit after adoption.
- **O4.** Audit placement: this design picks a new private record; the
  maintainer may prefer folding answer events into an existing store. The
  lifecycle journal is not a fit as written.
- **O5.** Inventory scope: the first slice lists answerable approval
  occurrences only, so the list can be shorter than the activity snapshot's
  pending count when clarifications are pending. The alternative is listing
  all kinds with an answerable marker. The recommendation is the narrower
  list; the route's name already scopes it to answerable decisions.
- **O6.** The response result shape must be pinned from the audited protocol
  schema at implementation audit time; this design does not restate it.

## Relationship to existing contracts

- [Session runtime v1](session-runtime-v1.md) owns the direction, the
  single-writer rule and the Claude answer contract; this note is the Codex
  answer proposal under its staging step 4.
- [Serve terminal transport v1](serve-terminal-v1.md) owns terminal input,
  attach and the blocked-input contract; this design adds no pane write.
- [Serve API v1](serve-api-v1.md) owns the route index; adoption updates the
  permissions row's canonical contract pointer, not its authentication.
- [provider turn signal evidence](../provider-turn-signal-evidence.md) owns
  the evidence; adoption updates the metadata-only statement with the narrow
  write-authority exception and the probe results.
