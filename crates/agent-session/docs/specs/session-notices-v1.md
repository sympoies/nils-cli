# Session notices v1

A session notice is machine-produced user-input text with a display marker.
`agent-session` owns the wire grammar and shared encoder/parser. The marker
never proves identity, source ownership, authority, permission or consent.
Anyone can paste it. Existing provider admission and authorization still apply.

## Wire contract

```text
<!-- agent-notice:v1 kind=schedule.tick source=scheduler id=Example-1 -->

Check the synthetic task status.
```

The header must be message line one, column zero, without a BOM or indentation.
It is one ASCII line of at most 512 bytes, excluding the line terminator.
The exact prefix is `<!-- agent-notice:v1` followed by one ASCII space;
the suffix is one ASCII space followed by `-->`.
Fields have exactly one ASCII space between them, in this order:

| Field | Required | Grammar | Maximum bytes |
| --- | --- | --- | --- |
| `kind` | Yes | `[a-z][a-z0-9]*(?:[._-][a-z0-9]+)*` | 48 |
| `source` | Yes | `[a-z][a-z0-9]*(?:[._-][a-z0-9]+)*` | 64 |
| `id` | No | `[A-Za-z0-9]+(?:[._-][A-Za-z0-9]+)*` | 96 |

Unknown fields, duplicate fields, reordered fields, empty values, non-ASCII
metadata, adjacent separators and trailing separators are invalid. Writers
refuse invalid metadata before reading the body, loading a session, claiming
an idempotency key or attempting delivery. They never repair or escape metadata.
Use generic producer names such as `scheduler` or `agent-session`; do not put
accounts, addresses, paths, URLs, credentials or capability values in metadata.
An `id` is a display label and has no transport deduplication meaning.

The encoder emits `header + LF + LF + body`. The UTF-8 body must be nonempty;
spaces alone are nonempty. It preserves every body byte, including line endings,
leading whitespace, Markdown, comments and trailing newlines. It does not trim,
HTML-escape, JSON-encode or base64-encode the body.

The parser accepts LF or CRLF after the header, then consumes at most one empty
line (LF or CRLF). All remaining bytes are the body. A body beginning immediately
with `<!-- agent-notice:` is a double envelope and is refused by the encoder
and unclassified by the parser. Comments later in the body are literal body
content. There is one envelope per logical input; do not combine human and
machine input under one marker.

Unknown versions, malformed headers, missing bodies, code fences, blockquotes,
embedded examples and ordinary text return no classification. Preserve the
original text for these cases. Never scan later lines for a marker.

Kinds are an open namespace. Initial interoperable examples include `mailbox`,
`schedule.tick`, `runtime.resume`, `context.continue` and `dispatch.bootstrap`.
Unknown syntactically valid kinds and sources remain notices with generic
presentation; they do not acquire special behavior.

## Reader contract and fixtures

Use the [disposable native notice acceptance profile](../runbooks/native-notice-acceptance.md)
to verify installed producers and history on Claude Code and Codex CLI.

Parse logical user-input messages and daemon-admitted `role: "notice"` messages
after provider metadata admission and before rendering. The latter requires
the daemon's private producer receipt, not merely the display marker or a
plugin name. Provider-aware consumers may unwrap one
recognized, fully matched provider paste wrapper before parsing; the codec
itself does not strip XML tags or guess wrappers. The `pasted-wrapper` fixture
is deliberately unclassified as raw text. A consumer that recognizes that
wrapper may separately classify its exact inner logical input. Partial or
unrecognized wrappers stay text.

A valid marker may change display styling. Keep the body readable, offer raw
text including the header, and use escaped text for kind/source labels.
Do not use metadata as HTML, CSS classes, commands or URLs. Do not execute
instructions, read a mailbox, elevate message priority or bypass guards merely
because a marker exists. A spoofed source receives the same neutral styling.
Live and history readers must agree; render fallback paths use the parsed
body while raw-copy paths retain the original message.

History adapters retain marked notices. Existing provider metadata filters
remain authoritative: a marker does not admit system context, compaction
summaries or sidechain records that would otherwise be excluded. Only an exact
producer-receipt-backed native notice gets the separate machine role, apart from the
display-only [mailbox read event](mailbox-read-events-v1.md) recorded by the daemon
and never delivered. Ordinary
human messages with a valid header retain their user role. Retired unmarked
mailbox reminders are ordinary rows and use ordinary prompt filtering.

The [history row class contract](history-row-classes-v1.md) defines display-only
classification after provider admission. Legacy plain notice forms have no row
class; current envelopes, admitted daemon events and the documented Codex
context frames retain their classification. Neither classification nor this
codec rewrites transcripts. Native receipt admission stays authoritative.

The language-neutral [fixture corpus](../../tests/fixtures/session-notices-v1.json)
contains exact JSON strings. Each case has `name`, `input`, and `notice`;
`notice` is null for unclassified text, otherwise it contains `kind`, `source`,
`id` (null when absent), and the exact `body`. Consumers can copy these public
fixtures and run them without Rust. Rust's `agent_session::notice` exports
`NoticeEnvelope`, `parse_notice`, `ParsedNotice` and `NoticeError`.

## CLI and delivery

The [summary writer design](#summary-writer-design) below extends this CLI in
a later implementation slice. The current command examples use today's body
input form.

```bash
agent-session notice <session> --kind schedule.tick --source scheduler \
  --body-file notice.txt --idempotency-key delivery-1 --format json
agent-session notice <session> --kind context.continue --source scheduler \
  --body-file notice.txt --idempotency-key delivery-2 --queue
```

Exactly one body source is required. `--id` is optional display metadata;
`--idempotency-key` remains the independent at-most-once transport claim.
Use [attempt status](send-v1.md#read-back-a-guarded-attempt) with the same
key and runtime launch ID to read back a keyed notice on the owning host.
`unknown` gives no retry permission. A confirmed native submission may
precede the notice history row. Native notice recovery never sends terminal
input.
Every notice forces idle and empty-composer checks, submits exactly once via
the existing guarded `send` path, and preserves its runtime/provider binding,
authentication, blocked-state, durable key, receipt and unknown-outcome rules.

### Batch notice submission

```bash
agent-session notice-batch <session> --items-stdin --idempotency-key batch-1 --format json < items.json
agent-session notice-batch <session> --items-file items.json --require-idle --require-empty-composer
```

One guarded submission carries several notices and wakes the recipient once.
Exactly one of `--items-file` and `--items-stdin` is required. The input is a
JSON array of 1..100 objects with exactly `id`, `kind`, `source`, `body` and
`created_at` (epoch seconds, fractions dropped). `id` is a stable display
identifier using the `id` grammar above, and `body` is already rendered text.
Every item is validated like a single notice, before any session or key is
touched. `notice-batch` accepts the same `--expect-runtime`,
`--expect-provider-session` and `--idempotency-key` guards, and always requires
idle and an empty composer. It has no `--queue`. A busy session refuses the
whole batch with `send-session-not-idle` and records nothing.

The submitted text is one ordinary envelope of kind `notice.batch` and source
`agent-session`, so delivery, native claims and receipts need no batch-specific
handling. Its body is the items in order. Each item is
`<!-- agent-notice-item:v1 at=<created_at> bytes=<n> -->`, then exactly `n`
bytes of that item's complete single-notice text, then one LF. History readers
(history pages and the live stream) split a valid batch row into one row per
item. Each row's `text` is byte-identical to a lone `notice`, its `timestamp` is
the item's `created_at`, and its `id` is the provider row id with `.<index>`
appended. A malformed batch, or one with more than 100 items, is not split.

The encoded batch must be at most 16 KiB (16,384 bytes), the native notice
bound, otherwise `notice-batch-too-large` before a key is claimed or anything
is submitted. Because a batch is never split across pages, a page can exceed its requested
`limit` by up to 99 rows; cursors still name physical provider rows.

Item `id`s deduplicate per session. An id recorded by an earlier submission is
skipped, as is a repeat of the same id inside one batch (the first wins). When
every item is already recorded, nothing is submitted and the receipt is still
`outcome: submitted`, so a caller that crashed between submitting and settling
its queue can resend and settle. This settle still checks `--expect-runtime`
and `--expect-provider-session` against the session record and refuses a
mismatch with `send-identity-mismatch`. Deduplication runs before the
idempotency key, so an identical resend succeeds, while a key already claimed
for different items is refused with `send-idempotency-key-used`. The most
recent 4096 ids per session are kept.

Batch submitters of one session run one at a time, from reading the recorded
ids through the send to recording the new ids. A keyed submission first ties
its key to the exact batch text. If a submission stops after the send but
before it records the ids, a resend of the same items with the same key settles
the same way. A key recorded as not submitted, or tied to other text, is still
refused with `send-idempotency-key-used`.

The receipt reuses the single-notice data under
`schema_version: cli.agent-session.notice-batch.v1`, plus `data.items`:
`{id, state}` per item in input order, `state` being `submitted` or
`already-recorded`. `message audit` advertises `notice-batch-v1` under
`notification_capabilities`; callers fall back to single notices on releases
that do not.

### Terminal delivery and queue mode

Codex terminal sessions use the verified terminal composer path; the complete
envelope or its verified single paste element must be observable before Enter.
Codex's blank composer rows can
hide typed spaces behind layout cells. Display matching supplies a candidate;
bounded cursor observations must also prove its logical length and row
boundaries before Enter or removal of an owned paste. An unproved candidate
remains unobservable, and readable owner additions are preserved.
When Codex 0.162.1 wraps a notice header into separate captured rows, the guard
retains their physical coordinates and verifies the header's logical start and
end before accepting those rows as a soft wrap.

For pastes longer than 1000 characters, Codex 0.162.1 can show one
`[Pasted Content N chars]` element. Only an exact single label whose count
matches the notice after CRLF/CR normalization and Unicode scalar counting is
a candidate. Cursor observations must prove one atomic editing unit before
Enter or single-unit cleanup. Extra input, multiple labels, a different count
and a typed literal label remain refusals.

`--queue` keeps the sender waiting on retryable busy admission refusals and on
the authenticated Claude native preclaim refusal
`authorization-composer-not-empty`. It retries guarded admission using the
same idempotency key. The notice leaves the draft and cursor untouched and can
submit once the composer is empty and the target passes the idle check.

If a provider event is pending at admission, the queue retries for up to five
seconds from the first such refusal. Time spent waiting for a busy turn before
that refusal does not count. On expiry, `send-provider-event-pending` keeps
`stage=admission` and `safe_to_retry=true`. The key remains available.
A pending event after the claim never triggers a retry.

Other failures stop the request, including an unsupported Claude transport
once idle. Queue mode requires `--idempotency-key`, which the guarded send path
claims when delivery proceeds so a caller retry cannot submit the notice again.
Post-paste failures retain their claim and report whether input remains.
Unknown input must never be cleared without ownership proof.

Claude Code releases in the tested range below support a separate native module
route on gate-enabled fresh launches, resumes and restarts (a restart relaunches
through the same resume path). It submits the full envelope directly through the
native API, without filling or pasting into the composer. The initial bound is
UTF-8 text only, no CR bytes, and at most 16 KiB for the complete envelope.
Accepted LF, row-trailing spaces and final LF bytes are preserved. The shared
codec does not acquire this delivery limit. Unsupported text returns
`notice-native-text-unsupported` before a new claim or input authorization.

Mounting uses the host operator rule `claude_native_notice` at launch; the
notice writer gate remains separate. Old runtimes, rule-disabled
launches and releases outside the tested range do not gain the module later.
They are never injected into, restarted or sent through a plain fallback by
`notice`. Matching private readiness must be followed by a fresh
identity/empty-composer handshake before claiming the operation. On this
supported attached notice branch, the fresh authorization's native
`prompt.read` result (empty text and cursor zero) supplies the composer fact;
a redundant screen-empty verdict is not required. Authorization must match the
current offer, operation, nonce, module and runtime/provider binding. Readiness
alone never authorizes text.

The module reports its first read using the existing bound `box_empty` and
`cursor` authorization fields, including negative observations. The bridge
validates the operation, identity and nonce before interpreting those facts;
an occupied composer refuses as `authorization-composer-not-empty` before any
claim or text response. The daemon records `recipient-composer-not-empty` and
keeps the generation queued. A nonzero cursor also refuses before authorization.

Human drafts, stale or fresh, remain until the human clears them. Native notices
never run screen-based stale-draft stashing or cleanup, and do not change its
observation timer. Ordinary terminal stale-draft admission is unchanged.

Runtime, idle, pending-ingress, account and claim
checks remain, and the module independently reads the draft again immediately
before submit. A human edit at that second read prevents submit and clear; the
consumed operation remains unconfirmed and never moves to terminal text.
Ordinary Claude prompts and Codex composer policy retain their existing proof.

### Tested Claude Code range

Native acceptance: PENDING for candidate `2.1.358`. Contract checks do not
prove native delivery. Before this draft range change may merge, attach the
exact-version native notice acceptance and complete reviewed merge gates.

Native acceptance: PENDING for candidate `2.1.356`. Contract checks do not
prove native delivery. Before this draft range change may merge, attach the
exact-version native notice acceptance and complete reviewed merge gates.

Native acceptance: PENDING for candidate `2.1.337`. Contract checks do not
prove native delivery. Before this draft range change may merge, attach the
exact-version native notice acceptance and complete reviewed merge gates.

Native acceptance: PENDING for candidate `2.1.330`. Contract checks do not
prove native delivery. Before this draft range change may merge, attach the
exact-version native notice acceptance and complete reviewed merge gates.

Native acceptance: PENDING for candidate `2.1.329`. Contract checks do not
prove native delivery. Before this draft range change may merge, attach the
exact-version native notice acceptance and complete reviewed merge gates.

Contract checks do not prove native delivery. Before a range-extension change
may merge, its PR must cite exact-version native notice acceptance and complete
reviewed merge gates.

The module depends on the provider's static module-loader rules and on native
API semantics, so the supported releases are a reviewed range, not a runtime
probe: `2.1.296` through `2.1.358` inclusive. The launch strictly parses
`<major>.<minor>.<patch> (Claude Code)` from `--version` and compares
numerically. An unreadable or unparseable version is unsupported. The probed
version is recorded in the module bootstrap; the module and readiness compare
the provider's reported version to it, and a provider row must carry the bound
version.

An earlier bound, `2.1.316`, rests on the module contract checks plus a
native run on that release, with the same hooks, API calls and environment
access as on `2.1.314`. The run showed: a gate-enabled fresh launch mounted the
module, a notice after an ordinary turn was delivered as a plugin-attributed row
with zero Enter presses and a repeated key was refused, a restart mounted a new
incarnation and delivered a fresh-key notice, and a gate-off launch recorded
`writers-disabled`
([#3136](https://github.com/sympoies/nils-cli/issues/3136#issuecomment-6541042426)).
A native run on `2.1.314` showed the same
([#3136](https://github.com/sympoies/nils-cli/issues/3136#issuecomment-6538469717)).
Those runs did not exercise other releases inside the range, long or non-ASCII
bodies, busy-turn delivery or Console rendering.

The range never widens at runtime. The upper bound is raised only by a
reviewed change that cites the module call-shape scan, `claude plugin validate`
and a native notice run on that exact release; moving the lower bound would make
older private ledger records unreadable and needs its own review. Sessions
started before an upgrade of `agent-session` lack the bootstrap field and stay
unattached until restarted.

The default-branch-only [scheduled release check](../../../../.github/workflows/claude-release-check.yml)
reads the official npm `@anthropic-ai/claude-code` latest stable release and
verifies the wrapper and matching Linux executable package against registry
SHA-512 integrity before an isolated temporary install. It runs the existing
call-shape and `claude plugin validate` contract tests with private home/config,
XDG and temporary directories, no inherited credentials, settings, plugins or
runtime homes, and no updater. Candidate discovery, compilation, installation
and execution run in a read-only job. A separate fresh runner holds provider
write permissions and consumes bounded JSON evidence only; it rechecks source
and registry metadata and regenerates the allowed range-only patch from trusted
source before comparing the artifact. It never executes the candidate.

In-range releases create nothing. A newer failing
candidate upserts one version-keyed issue; a newer passing candidate prepares
one version-keyed draft PR changing only the maximum and directly necessary
expectations and prospective docs. Exact source, version, integrity, commands,
exits and run artifacts accompany the candidate. Existing human edits, review
activity, ready/closed decisions and occupied branches are preserved; candidate
creation failure is actionable in the retained report and failure issue. First
failure evidence and candidate branches stay immutable; later runs reuse the
version-keyed records and retain fresh evidence in their run artifacts.

**Contract success never claims native success.** Each future candidate starts
with **Native acceptance: PENDING**. Exact-version native notice acceptance and
reviewed merge gates remain required before extending the range. The check does
not merge, release, deploy or widen a running module's range. Its schedule
reduces detection delay but cannot guarantee beating every external auto-update;
it does not define host pinning or update policy.

Every Claude launch, resume and restart that does not mount the module records
why in a private `attach.json` beside the incarnation (`state` `not-attached`,
`reason`, the observed `provider_version` or null, and the `supported_min` /
`supported_max` in force at launch). Reasons are `host-rule-disabled`,
`provider-version-unsupported` and `provider-version-unreadable`. The record is
diagnostic only and grants nothing. Restart and glance views expose the
recorded `native_notice` launch state and reason; resume, start, `list` and
board views report the per-incarnation verdict from the same readiness check
notice admission uses: the recorded `not-attached` state and reason,
`mounted-not-ready` with `module-binding-mismatch` or
`module-readiness-unavailable`, or `attached`.

Admitted Claude notices without matching candidate module readiness are refused
with `guard=transport`, `stage=admission`, `atomic=false`, `pasted=false` and
`submitted=false`, before temporary input creation, buffer loading, paste, Enter
or a new idempotency claim, and carry `native_module`:
`{attached: false, reason, provider_version, supported_min, supported_max}`
(`provider_version` is a string or null). The code separates the causes:

- `notice-native-version-unsupported` when the recorded reason is
  `provider-version-unsupported` or `provider-version-unreadable`.
- `notice-transport-unsupported` for every other case, with `reason`
  `host-rule-disabled` or `unrecorded` (a runtime that recorded nothing).
- `notice-native-unavailable` when the incarnation did mount the module but its
  readiness fails (for example an older module build or a rebinding
  conversation): `native_module` is `{attached: true, reason}` with `reason`
  `module-readiness-unavailable` or `module-binding-mismatch`. Such an
  incarnation is never reported as not attached.

Existing identity, idle, empty-composer and used-key checks still take
precedence. A fresh key refused at this boundary remains available for a
separately supported guarded send; an already consumed key continues to return
`send-idempotency-key-used`. Neither code adds a retry or fallback permission.
Consumers that match refusal codes literally must add
`notice-native-version-unsupported`; `agent-session` keeps no legacy code for it.

Every encoded notice is multiline, including one-line bodies. Claude can
collapse its paste into an opaque placeholder that does not prove complete
logical-draft bytes or ownership for safe clearing. This broad refusal supersedes
the former `send-notice-trailing-spaces` restriction for Claude terminal notices.
The codec preserves all body bytes, and Codex native and terminal delivery remain
unchanged. The native module does not weaken this terminal containment. Real
Claude short/long submission, rendering, trailing-space and refusal acceptance
remain separate gates under
[#3068](https://github.com/sympoies/nils-cli/issues/3068) and
[#3002](https://github.com/sympoies/nils-cli/issues/3002).

The exact unsupported admission receipt proves no new transport attempt. It adds
no automatic fallback and does not authorize replay after an unknown, mismatch,
timeout or used-key outcome. Successful unguarded multiline input does not prove
a safe automated full-envelope fallback.

Optional `--expect-runtime` and `--expect-provider-session` add caller bindings.
There is no allow-blocked, arbitrary-key or terminal fallback mode.
The JSON envelope is `cli.agent-session.notice.v1`, with the guarded send
receipt fields. `send` retains general input semantics and adds no marker.

A Codex native `send-idle-unobservable` notice refusal carries the same
`error.details.native_idle_reason` and `error.hint` as a guarded send. The
closed-set reasons and recovery actions are defined in
[Send v1](send-v1.md#observation-limits); unknown provider status strings and
error payloads are never retained. This diagnostic does not admit another
state, bypass identity checks, or change key consumption. Where the daemon
records such a pre-attempt notice refusal, its `provider-not-ready` reason
detail is `send-idle-unobservable:<native_idle_reason>`, using the same closed
set. No new observation or transport fallback is introduced.

Codex app-server runtimes use native submission. Codex terminal runtimes require
exact composer verification of the known multiline envelope before submission;
Claude uses the supported native module route above or refuses before input.
A refusal never downgrades to raw tmux or presses Enter. Live
provider/compaction readback remains follow-up acceptance under
[#2986](https://github.com/sympoies/nils-cli/issues/2986).
A native unknown outcome retains its claim; inspect the existing receipt and
provider history instead of retrying with a fresh key.

Native Claude success adds `native.transport: "claude_mod"` and
`native.confirmation: "notice_row_observed"`, with zero physical Enter presses.
It requires an exact native result and one exact new provider row in the same
runtime/provider binding, followed by identity reacquisition within the original
local send budget. The provider row keeps its system/plugin attribution;
ordinary human/last-prompt selectors are unchanged. This is the private daemon
attesting its own operation, not a provider signature or human authorship.

The operation is durably consumed before releasing text to the module. A drop,
mismatch, crash, timeout or missing confirmation retains consumption and returns
`notice-native-unconfirmed`, never the safe unsupported-admission receipt.
`notice-native-unavailable` ends a one-shot send and never authorizes a fallback.
Each attempt has one local budget. An already authorized provider call may
execute or complete later. No remote cancellation or atomic composer guarantee
is implied.
The route never clears a new or unknown human draft.

Pre-claim `notice-native-unavailable` errors carry a stable `error.details.reason`
and include that reason in the text error. The reason contains only a fixed label:
no notice text, request values, nonce, provider binding or filesystem path.

| Reason | Refusal |
| --- | --- |
| `baseline-unprovable` | The provider transcript cannot be safely baselined. |
| `listener-open` | The native endpoint could not be opened or its offer published. |
| `authorization-timeout` | The authorization exchange exhausted the original send budget. |
| `authorization-connection` | The authorization connection failed or closed early. |
| `authorization-protocol` | The incoming HTTP/JSON exchange is invalid. |
| `authorization-payload` | The authorization body does not match its required shape. |
| `authorization-path`, `authorization-schema`, `authorization-operation` | The request path, schema or operation does not match. |
| `authorization-binding`, `authorization-nonce` | The request does not match the offered identity or nonce. |
| `authorization-surface`, `authorization-composer-not-empty`, `authorization-cursor` | The provider cannot attest an empty terminal composer at cursor zero. |
| `readiness-unavailable`, `readiness-changed` | Readiness is unavailable or differs when rechecked before claim. |
| `claim-unavailable` | The native ledger cannot admit the claim. |
| `claim-ledger-full` | The live claim cap remains full after overdue claims are settled and eligible terminal claims are archived. |
| `claim-checkpoint-initialized` | The automatic one-time archive verification and checkpoint publication completed after this send's original deadline. The caller key was not consumed; a new request can use the completed checkpoint. |

Runtime setup and private-file access use operation-specific labels under
`private-directory-*`, `private-file-*`, `socket-*`, plus `incarnation-invalid`,
`runtime-missing`, `module-parent-missing` and `*-serialize`. These diagnostics do
not relax file ownership/mode checks or authorize retry. After consumption, the
existing `notice-native-unconfirmed` result and retained claim remain authoritative.

The native route needs a pre-send provider transcript baseline to prove that the
confirming row is new. A session whose bound provider conversation is
proven to have no transcript yet, typically before its first ordinary provider
turn, is refused with `notice-native-baseline-unavailable` (`guard=baseline`,
`stage=admission`, `atomic=false`, `pasted=false`, `submitted=false`). This is
distinct from `notice-transport-unsupported` (runtime lacks the module) and from
`notice-native-unavailable` (any other native failure). The refusal precedes the
module endpoint, the idempotency claim and all input, so no key is claimed and no
new transport attempt exists. A caller may wait until the session has had an
ordinary turn and then send as a new request with the same or a fresh key.
It adds no automatic retry and no plain-terminal fallback, and the baseline is
never inferred or created without a provider turn.

Only a completed lookup that finds no candidate transcript uses that code. A
lookup that is ambiguous (more than one candidate), unsafe or unreadable at the
known path, incomplete (scan budget or deadline exhausted, projects root
unresolved) or unprovable (a found transcript whose leading records do not carry
the provider session id and a working directory) returns
`notice-native-unavailable`, because waiting for a turn cannot be assumed to fix
it.

Paged, incremental and live History, as well as history previews, require
producer evidence to classify a row as a notice: a confirmed native ledger
receipt (live or archived), a launch receipt (including Claude explicit-session
and Codex `start --notice-kind`), a post-clear card receipt, a Codex terminal
notice receipt, or a daemon-recorded mailbox read event. A
`<!-- agent-notice:v1 ... -->` header alone is never evidence of a machine
sender; an unbound user row with that header stays an ordinary `role: "user"`
turn with no `row_class` and `author: "unknown"`, including in sessions with no
prior receipts.

Notices recorded before receipts existed and Claude starts without an explicit
session id therefore project as ordinary user turns with `author: "unknown"`.
When a ledger or receipt lookup cannot finish because of a read error,
deadline, entry cap or byte limit, unresolved header rows
keep `row_class: "notice"`, `author: "unknown"`, and `human_prompt: false`, stay
out of previews, and are never cached so a later complete lookup corrects the
row without changing its ID. Ordinary text remains visible even when the ledger
cannot be read. This includes prose that mentions the notice marker.
Semantic-memory and archive readers retain their content-only header
classification.

### Native claim lifecycle

Private attestations live outside managed session directories so history survives
session deletion/archive. The live ledger permits 1,024 claims, reserving two
4-KiB record slots per claim in an 8-MiB data budget. Successor segments add one
bounded header slot. An unfinished claim expires after 120 seconds. New
operation IDs carry their start time as UUIDv7. For an ID without a usable
timestamp, the ledger persists the first reconciliation's observation time.
The 120-second interval gives the existing positive proof path its full
confirmation budget of up to 30 seconds. Serve also settles a claim on its
next reconciliation when the bound runtime has stopped, is missing, or
has a different launch ID or generation.

Reconciliation writes an `unknown` terminal with `claim_expired` or
`runtime_retired` and seals it through the existing archive. A recorded
terminal outcome wins over reconciliation. The archive retains the unknown
state and the key and operation reservations. Admission at capacity also
settles overdue claims and seals eligible terminal records before consuming a
new key. It refuses with `claim-ledger-full` if the live set remains full.
Neither refusal nor uncertainty authorizes plain input or replay.

Submitted and dropped claims become eligible for capacity archival after one
hour. A valid terminal timestamp is used when available. For an
undated/invalid/future timestamp, the writer persists a conservative
first-observed time and retains it in later sweeps. Capacity work uses the
original send deadline. Both reconciliation and capacity work hold the stable
private `store.lock` exclusively, and readers take its shared lock.

The archive is an append-only set of sealed segments in `history/claude-notices`.
The genesis `ledger.jsonl` and each retired successor retain their exact bytes;
no record is truncated, deleted or rewritten. A successor copies the still-live
records exactly. Immutable manifests link predecessor manifests, sealed data and
compact key-index segments by SHA-256; the successor header binds the sealed
segment and its index. The directory stays owned `0700`; live data, index,
manifest, pointer and lock files stay owned regular `0600` files. Retired data,
including genesis, is sealed `0400`. All reads reject symlinks and wrong owners.

Each compact index permanently retains domain-separated hashes of the managed
session/caller-key pair and operation identity. The authenticated checkpoint
indexes these reservations and exact row attestations. Admission checks its
search paths and live claims before consuming a key. Archival, session deletion
or a new runtime cannot make a retained key reusable. History looks up the
requested history identity and physical row offset, merging identical copies
and rejecting ambiguous bindings. Exact claim/terminal/provider-row checks
remain; this lifecycle adds no text-based notice classification.

Successor data, index and immutable manifest files are fsynced before an atomic
`current.json` publication. Unreferenced preparation files confer no claim or
key authority and remain untouched after interruption. Before publication, the
prior committed segment remains authoritative; afterward, all referenced
objects are durable. A durable `layout.json` marker precedes any unique record
in the successor, so missing committed metadata cannot select the genesis path.
A first publication interrupted before that marker contains copies only; the
next writer completes the marker before writing. Missing or corrupt selected
metadata, live state or accessed authenticated index pages fail closed before
key consumption. An unfinished operation can finish against its unchanged claim
hash. Full validation of checkpointed historical originals is described below.

After the pointer is durable, the writer seals the retired segment before any
unique successor write. If interrupted before sealing, the next writer verifies
the exact published tip and completes its seal; readers reject writable archives.
The `0400` guard rejects new older-writer opens, but cannot revoke open descriptors.

Every native notice writer sharing one state directory must upgrade together.
Stop every `serve` daemon and any `agent-session notice` process on the old binary
for that state directory before the first new-binary write, including queued
notice writers. Otherwise a retired segment can change and both native notices
and Claude History reads fail until repair. Independent state directories can
activate separately. Broker/proxy helpers and provider sessions do not write
this ledger. Use the reviewed version for archive-aware History reads as well.
The current implementation selects one live segment, with no dual writes or
older-path fallback after publication. No live-state migration or release is
part of fixture validation.

### Indexed archive checkpoint and full audit

The first new writer automatically verifies the entire existing manifest chain,
archive hashes, records and key indexes under `store.lock`, then constructs an
additive `checkpoint.json` and private `index-<uuid>.bin`. Existing archive bytes
are never rewritten. This one-time import has a separate one-hour limit so it
can finish even when the initiating send expires. After publication an expired
send refuses with `claim-checkpoint-initialized` before the key callback; later
requests use the completed index. History refuses an archived store until its
first writer has completed the import, or the explicit audit has initialized it.
Ordinary unarchived live ledgers remain readable during upgrade.

The owned `0600` checkpoint authenticates the current manifest reference and the
root of an append-only SHA-256 search tree. Each edge binds a page's offset,
length and digest. Pages are at most 16 KiB, searches have a hard 32-page depth
limit, and sorted authenticated keys prove absence as well as presence. Normal
admission uses two reservation searches plus the bounded live ledger; History
uses a proof search for each physical row it visits, rather than loading all
proofs for the state directory or even all proofs for one history. No process
cache or warm daemon is necessary for these bounds.

A rotation batches at most the live claim cap into new immutable pages. It
fsyncs those pages before atomically publishing the checkpoint root. If stopped
after `current.json` advanced but before that root changed, a writer verifies
the single successor generation against the prior checkpoint and recovers it;
readers refuse the incomplete publication. Unreferenced tail pages confer no
authority. A missing committed checkpoint is never rebuilt over the indexed
layout marker. That new marker also makes prior writers refuse the directory;
all writers sharing it must quiesce and upgrade together before the first import.

Independent prepared-file flushes overlap in small scoped groups (at most three
files), and all of them finish before the existing publication/directory
barriers. A completed in-process rotation reuses its already verified live
scan; interrupted-publication recovery independently verifies the published
archive bytes and key index. No durability barrier is removed.

Normal calls validate the checkpoint, current manifest, live segment and every
accessed search/proof page. They **do not rescan checkpointed historical
originals or unvisited index pages**. Therefore corruption or removal in those
unvisited originals is detected by the explicit full audit, rather than by every
notice or History request. This is the integrity/performance trade-off of the
checkpoint: checking every original file on every call would still grow with
the number of small archive generations. Original attestations remain fully
verifiable against the retained chain.

Run the full audit after a storage incident, when verifying retained provenance,
or before treating a copied/restored store as verified:

```bash
agent-session --state-dir <state-directory> notice-store audit --format json
```

The audit verifies all original references and records, every reachable index
page, equality of indexed reservations/proofs with those originals, and the live
segment. Initial checkpoint construction verifies the complete original
provenance before building the index. Existing
corruption refuses with `notice-store-audit-failed`; the command never discards
or repairs altered originals or an inconsistent committed checkpoint. Its
`--timeout-seconds` defaults to 3,600 and accepts 1..86,400; the automatic first
import can finish outside that initiating deadline, just as for other writers.
Audit cost and initial
import cost grow with retained provenance and are separate from normal send and
History deadlines.

Explicit synthetic scale measurements live in the ignored
`admission_and_history_scale_measurement` test. Invoke it separately through the
repository resource gate; it covers 10k, 100k and 1M archived claims at both 1,000
and 20 claims per generation, with a nearly full live ledger. The targets are
100 ms warm and 500 ms cold for ordinary pre-callback admission work and a
History page.

Rotation-triggering admission has a separate 500 ms bound warm
and cold, including its durability barriers. The existing native send budget
is 15 seconds: the rotation ceiling consumes at most 3.34% of a full budget,
leaving at least 14.5 seconds for other phases. Prior phases share that budget;
any shorter remaining deadline still refuses before key consumption. No
deadline or durability barrier is relaxed to meet the measurements.

Cold measurements use fixture-local Linux page-cache eviction advice, without
dropping the shared host's caches; they do not claim an uncached filesystem
metadata or device-cache worst case. The PR records observations and one-time
import costs, separately from these targets.

Initial prompts can explicitly use the same encoder:

```bash
agent-session start --agent claude --prompt-file prompt.txt \
  --notice-kind dispatch.bootstrap --notice-source scheduler --notice-id start-1
```

The same flags work with `--prompt` and `--prompt-stdin`, including
`--via-console`. Encoding occurs before launch; ordinary start prompts remain
unchanged. These flags classify only the supplied prompt, not native commands.
For a fresh Claude explicit-session launch or fresh Codex launch, the runtime
stores a private launch receipt on the target host (for Codex, pinning it to
the launch's first bound conversation id once captured).

Console starts carry optional `notice_kind`, `notice_source`, and `notice_id`
fields beside the already encoded `prompt`; the target validates the metadata
and stages that prompt without encoding it again. Omitted notice fields mean
an ordinary start, including requests from the preceding release. History uses
the receipt to identify the first human user row of that launch's conversation
by its exact prompt digest, including when Claude wraps the prompt in a single
paste envelope. Keep `/compact` and other control actions in their existing
command paths.

Only the first eligible user message can match. Skip provider context,
including typed Codex context. A different first input rules out later
copies, even if the text matches. Codex must carry the exact submitted text
in one text input. Do not discard images or join items to manufacture a
match. Only an immediately adjacent matching `user_message` can be its echo.
Claude accepts the exact bytes or one complete paste envelope with matching
four-digit hexadecimal IDs. Inside that envelope only, Claude may append
one LF if the submitted text had none. Preserve all other whitespace.
Verify the same logical bytes and physical JSONL row on every projection.

### Initial prompt origin

Fresh terminal starts use one receipt in the managed session directory,
`initial-prompt.json` for ordinary prompts or `launch-notice.json` for
explicit notices. Both use the same schema and matcher.

- `schema_version` is `agent-session.initial-prompt.v1`. The `launch` object
  contains `session_id`, `incarnation`, `generation` and nullable `profile`.
  `provider` is `claude` or `codex`. Claude requires an explicit
  `provider_session_id`. Codex pins the first verified conversation for
  this launch once, possibly after submission. Resume and clear never
  transfer a receipt to a new conversation.
- `bytes` and `sha256` describe the staged UTF-8 bytes. Only notice receipts
  carry `kind` and `source`. No prompt body is stored in the receipt.
- `state` starts as `prepared` before release. Only successful paste and
  Enter permit `submitted`. Refusal, failure or an unknown result leaves
  no claim. Neither pane changes nor input classification prove delivery.
- A bounded history or preview lookup verifies the first eligible frame
  under the rules above. Incomplete reads can retry. A mismatch ends the
  claim as `rejected`. Only `accepted` records carry `offset` (zero-based
  byte position) and `row_sha256` (SHA-256 of the original JSONL bytes
  excluding LF or CRLF). All digests use lowercase hexadecimal.
- Consumers must verify the launch, profile, provider, pinned conversation,
  offset and payload digest before attributing a frame. Conflicting evidence
  or a changed row cannot move the claim. Ordinary prompts keep their user
  presentation. Later identical human input remains eligible for previews.
  Receipts live with the managed session. There is no historical backfill.

No independent provider acknowledgement is required. If the terminal
reports success but the provider drops the prompt, a person submitting
identical bytes as the first eligible frame is indistinguishable.

### Notice presentation across upgrades

A `launch-notice.json` written before the submission lifecycle contains
`launch`, `kind`, `source`, `bytes` and `sha256`, with or without
`provider_session_id`. It has no `schema_version`, `provider` or `state`.
The managed session identifies the provider. A pinned notice keeps its
history role and stays out of prompt previews only when the launch, profile,
conversation, metadata and exact first frame match. An unpinned Codex
notice can acquire its first verified conversation ID once, including
during resume before the launch generation changes.

This evidence establishes display intent only. Pinning adds just the
conversation ID. History never adds a submission state or an accepted row.
An ordinary `initial-prompt.json` always requires the full lifecycle.

On rollback, older binaries ignore `initial-prompt.json`. Their strict
notice readers reject the extra fields in a versioned `launch-notice.json`,
so history skips that binding and the row can appear as user input in
history and previews. On a binary with Codex pinning, resume can fail with
`launch-notice-invalid` when it first captures a conversation and tries to
pin the versioned receipt.

### Launch notice response

Successful fresh start JSON includes `launch_notice`: `written` when the
private launch receipt was saved, `not-requested` when no notice kind
was supplied, or `unavailable` when the provider launch cannot bind that receipt.
It appears at `data.launch_notice` for direct starts and
`data.session.launch_notice` for Console starts. Receipt write failures still
fail the start through its existing cleanup path. This field contains no prompt
or notice metadata. Upgrade the target daemon before dispatching notice starts:
the preceding release ignores the new fields and cannot report or write the receipt.

Console routing also requires the edge to forward the notice fields and return
`session.launch_notice`; the coordinated edge change is
[salon#406](https://github.com/sympoies/salon/issues/406).

## Shared kind-to-label table

This table is the single design source for both summary rendering (#3228) and
anchored historical text recognition (#3226). The stored-title column records
text already present in transcripts; it is not an accepted writer alias.
A dash in the stored-title column means there is no additional title.

| Kind | Label | Stored title when different |
| --- | --- | --- |
| `mailbox` | Mailbox | — |
| `mailbox.wake` | Mailbox | Mailbox wake |
| `mailbox.read` | Mailbox read | — |
| `mailbox.alert` | Mailbox alert | — |
| `mailbox.bounce` | Mailbox bounce | — |
| `schedule.patrol` | Patrol | — |
| `schedule.pulse` | Pulse | — |
| `schedule.tick` | Schedule | — |
| `compact.reminder` | Compact reminder | — |
| `compact.resume` | Compact resume | — |
| `runtime.resume` | Resume | — |
| `context.continue` | Continue | — |
| `dispatch.bootstrap` | Dispatch start | — |
| `dispatch.role` | Role dispatch | — |
| `session.handover` | Handover | — |
| `monitoring.service` | Monitoring | — |
| `monitoring.mirror` | Monitoring mirror | — |
| `monitoring.delivery` | Monitoring delivery | — |
| `role.restart` | Role restart | — |
| `role.unavailable` | Role unavailable | — |

An unknown valid kind renders its exact kind token as the label. No namespace
prefix matching, title-casing, sender-selected label or consumer label registry
is added. Historical title matching yields only `row_class: "notice"`, not
invented kind/source metadata. In particular, the shared Mailbox label does not
require choosing between the `mailbox` and `mailbox.wake` kinds for raw text.

## Saved-draft residue recognition

Before stashing an observed stale composer, the runtime checks its last exact
notice/automation paste for the same session incarnation. Equal text or a
nonempty prefix of that paste is runtime residue: clear it through the existing
exact cleanup path without creating a saved draft. A different incarnation or
an edited text that is no longer a prefix does not inherit that ownership.
Restore and ordinary user-draft preservation are unchanged.

When that ownership evidence is absent, this is the single fallback match table.
Matches are anchored at the start of the first line; title words elsewhere do
not classify user text as residue. No whitespace trimming or substring matching
is applied.

| First-line shape | Definition |
| --- | --- |
| Notice header | Starts with the `agent-notice:v1` HTML comment header, closed on the first line. |
| `<Stored title>:` plus one ASCII space | A label or stored title in the shared kind-to-label table above. |
| `Mailbox: <summary>; agent-session message inbox` | Whole first line; see [mailbox contract](coordination-mailbox-v1.md). |
| `Read: <absolute agent-session> message inbox --session <recipient> --format json` | Recipient inbox command; followed by a `Show:` command for a message body. |

Unknown titles and text that only contains a title word mid-line are user drafts
and remain saved byte-for-byte. These rules concern composer cleanup only;
they do not change history classification or authorize notice delivery.

## Summary writer design

This section is a design for #3228, not a claim that `--summary` is released.
The later implementation adds `agent-session notice --summary <TEXT>`.
`TEXT` must contain 1..70 Unicode scalar values, with at least one non-whitespace
scalar. Reject CR, LF, U+0085, U+2028 and U+2029 so it occupies one logical line.
Reject other C0 controls and U+007F as well. A combining mark counts separately;
a non-BMP character counts once. The bound excludes the label and the separator
(a colon followed by one ASCII space).
Do not trim, normalize, split, truncate, strip a sender prefix or wrap a summary.

An invalid summary returns usage failure `notice-summary-invalid` (exit 2),
before body reading, target/session lookup, idempotency claiming or delivery.
Its bounded diagnostic describes the rule without echoing the supplied text.
Over 70 scalars is refused, never shortened. This does not change metadata
validation, the writer gate or transport-specific envelope size limits.

Render exactly `<Label>: <TEXT>` as the first body line, using the shared table.
One body source remains required. Given detail bytes `body`, the renderer emits
`<Label>: <TEXT>` + LF + `body`; the codec then emits the unchanged v1 header,
LF LF, and that rendered body. Empty detail bytes are permitted with a valid
summary and emit only `<Label>: <TEXT>` with no added LF. Otherwise the detail
bytes, including CRLF, leading spaces and final newlines, are untouched. Existing
parser double-envelope refusal remains; detail text is literal body content.

Summary formatting does not add wire fields or alter parser results for stored
bodies. No-summary calls do not invoke the renderer during migration.

The two external senders, a coordinator and a monitoring bridge, pass their own
unprefixed summary and unchanged detail body. Neither keeps its own first-line
renderer. Stored bodies are read as stored; readers do not require the new
first-line shape or relabel old bodies. Start-prompt flags are outside this
notice-command change.

### Mailbox byte invariance

The internal mailbox producer calls the same label/line renderer directly,
with kind `mailbox.wake`, source `agent-session` and no display id. It passes
`agent-session message inbox` for a fixed wake, or the existing spelled-out
count string plus `; agent-session message inbox` for a coalesced wake. It adds
no detail body or terminal LF. Header, separator and body must be byte-identical
to their current values. Preserve category order, punctuation and spacing.

Only this internal count producer is exempt from the external CLI's 70-scalar
summary-input bound: the existing quota-bounded count line can be longer.
Calling `notice --kind mailbox.wake --summary ...` does not gain that exemption.
It is not a new flag, delivery path or sender-controlled exception. Plain fixed
and count reminders are retired; only the encoded envelope is a mailbox wake.
The [schema fixture](fixtures/history-row-classes-v1.json) includes exact fixed,
single-count and all-category wake envelopes, including a line over 70 scalars.

### Sender migration and retirement

The existing body-only writer is a bounded external-sender migration condition,
not a new writer mode. Until both external senders confirm migration, omitting
`--summary` leaves all output bytes unchanged. The removal slice makes summary
mandatory for every `notice` kind in the first release after both confirmations;
the coordinator assigns that release number. It deletes the no-summary branch
and its tests, migrates all supported callers, examples and completion assets,
and refuses omission as `notice-summary-required` (exit 2) before body reading
or delivery. No kind keeps an alternate writer form.

Owner: the release coordinator, with confirmations from both external sender
maintainers. Review date: **2026-11-30**. Hard expiry: **2026-12-31**. The
implementation slice must record the exact transitional occurrence as an
`external` retention row in `scripts/ci/own-compat-allowlist.toml`, linked to
[#3228](https://github.com/sympoies/nils-cli/issues/3228), naming the external
sender CLI integration versions and owner. That row
expires no later than the hard date and is deleted with the branch. The design
adds no audit exception before a runtime occurrence exists.

At review, record
both confirmations, the concrete first-disallowed release and its scheduled
removal; missing confirmation is escalated to the coordinator before expiry.
The 2026-11-09 consumer fixture target is independent of this sender review.

## Rollout and remaining work

### Daemon continuations and machine history

Usage recovery, Codex app-server recovery and Codex capacity recovery use the
shared encoder with kind `runtime.resume` and source `agent-session`. Their
generated bodies, and generated mailbox wake bodies, remove ASCII spaces
immediately before line endings before encoding. This is producer formatting;
the shared codec and caller-supplied notice bodies remain byte-preserving.
Bootstrap prompts and mailbox read events contain caller text and do not gain
permission to rewrite it.

The scheduler transfers its durable claim and record lock into daemon notice
preparation. A continuation retains the exact runtime, provider conversation,
account binding, interrupted predecessor, activity revision, recovery cause and
logical generation. It does not cancel itself as manual input. Only the
matching interrupted boundary is eligible; unrelated working activity,
attention, replacement or an occupied composer refuses. Capacity recovery does
not query usage. Its supported structured route may continue a matching
interrupted non-idle provider; terminal non-idle delivery is unsupported.
Operator notices retain their idle and empty-composer requirements.
Scheduler admission never invokes operator stale-draft repair: an occupied
composer is refused without stashing or clearing it, including a draft already
observed as stale.

Codex scheduler, mailbox controller start/steer, and operator app-server notices
share the existing bounded attestation owner and its Codex proof variant. Existing Claude records retain their shape and interpretation.
The Codex claim binds the full runtime/provider/account identity, canonical
envelope digest and length, original budget, baseline and provider client id.
An acknowledgment alone is insufficient: absent unique physical-row proof,
the operation remains `notice-native-unconfirmed`, durably consumed and never
replayed. Missing rows never authorize resend.

At the actual Codex receiver, after the queue/record-lock handoff and before the
single native write, repeat the preserving-draft empty-composer observation
under the reacquired record lock and original deadline. An occupied or
unobservable final snapshot refuses with no native input or draft repair.
Typing or redraw after that final observation remains non-atomic, as with
other composer admission.

Codex scheduler recovery retains one 30-second original deadline through queue,
write, physical-row confirmation and identity reacquisition. Only this additive
scheduler claim permits `original_budget_ms` up to 30,000; other variants retain
the 15,000-ms attestation ceiling. Claude/operator time bounds and all byte and
storage bounds remain unchanged. No stage restarts the budget.

The external source basis is Codex 0.162.1: `ResponseItem::Message` in
`protocol/src/models.rs`, `record_user_prompt_and_emit_turn_item` in
`core/src/session/mod.rs`, and the `UserMessageItem` event conversion in the
protocol crate. The client id belongs to the separately
persisted user event, rather than the visible response row. The join therefore
uses a closed, baseline-bounded slice ending at the unique event carrying the
claim's client id. It requires exactly one preceding physical user response
row, exact envelope bytes and a provider turn identity matching the
acknowledged turn. Any interleaved or ambiguous user row, duplicate client-id
event or missing turn join rejects proof. Both physical offsets and raw-row
digests are retained; history projects only the original response-row id.
There is no matching-text authorization or open-ended transcript suppression.

Only positively attested rows receive `role: "notice"`, complete exact envelope
text, `human_prompt: false`, no human prompt-request association, no images and
no exposed receipt token. A deliberate human envelope keeps its provider user
role. Bootstrap and authenticated hook rows without authoritative association
remain unsupported proof forms; neither a fabricated turn nor another delivery
may supply that association. Source fixtures do not establish native acceptance.

Mailbox controller start/steer and operator app-server notices retain their
admission guards. When a first idle mailbox wake would create the rollout,
Codex 0.171 identifies the intended path in the exact loaded thread's idle
snapshot. The controller requires an authoritative session with no observed
turn, a verified empty composer, and an absent file at that bound path inside
the provider's sessions directory. The original claim starts at byte zero and
confirmation reads the provider-created file with the same exact row and
client ID checks.

An existing rollout must be pinned before claiming an attempt. If history lookup
cannot find the rollout for an idle wake, the controller can pin the exact live
thread's validated file. Every idle Codex mailbox wake checks the bound composer
before claim and observes it again at the native write boundary. An occupied
composer leaves the generation queued and records `recipient-composer-not-empty`
in the attempt history. An unobservable composer records
`recipient-composer-unobservable` and also defers delivery. These read-only checks
preserve the draft, and the controller retries once the composer clears or an
eligible in-turn checkpoint can handle the wake. A composer refusal at the native
write boundary is retryable because the receiver has made no native write.
Typing after the final pane snapshot remains non-atomic with the native write.

Both controller routes carry the claim's client id; the controller
reacquires and revalidates the record lock through the actual native write,
then releases it before provider ingress. A native attempt without exact proof
stays unconfirmed and cannot be confirmed by a later text/timestamp match.
Codex terminal sends use a separate receipt tied to the confirmed response
offset and digest. If confirmation ends before the paired event arrives,
readers recheck the response and only its immediately following complete line.
An identical later submission remains a user turn.

All new writers require the explicit environment gate
`AGENT_SESSION_NOTICE_WRITERS=1` in the CLI caller environment. Unset or any
other value returns `notice-writers-disabled` before reading a body or starting
a runtime. The default remains off until compatible readers and downstream
mirrors are deployed. This does not enable any writer globally. The internal mailbox producer uses
this gate; scheduler continuations use it as well.

Deploy the spec/codec first, then compatible readers and mirrors, then enable
writers only in the intended caller environment. Roll back by unsetting the
writer gate; retain readers for notices already stored in history. Internal mailbox reminders call the same encoder directly with kind
`mailbox.wake`, source `agent-session` and no display id. The body is the
coalesced live unread-count reminder, for example `Mailbox: 1 handoff, 2 report;
agent-session message inbox`, followed by the recipient read and show commands described in the
[mailbox contract](coordination-mailbox-v1.md). It never contains message bodies. Idle and working Codex retain
their existing start/steer paths; authenticated hook claims return the same
notice text. Supported terminal recipients use guarded notice delivery,
including the existing native Claude module. This preserves the mailbox's
single generation/incarnation claim across controller and hook paths.

When the writer gate is off, the receiver is unattached, or module readiness
is unavailable, Claude mailbox delivery can select the guarded single-line
text wake described in the mailbox contract. A failed or uncertain native
notice attempt never authorizes a plain fallback or a second attempt. Attempt receipts retain
the exact envelope and `mailbox-notice.v1` format; positive observation can
resolve an uncertain notice, while absence keeps it parked. Retired prompt formats are not recognized or replayed; retained attempt bytes
are evidence only. No mailbox producer shells out
to `notice`. Scheduler continuations reuse the same encoder and attestation owner.

Readers must accept and validate the separate notice role before native writers
are enabled. Machine notices must not acknowledge a human outbox item or become
last-user previews, stuck/pending signals, unread/attention input or automatic
title input. Source tests, review, installation and real native/rendered
acceptance are distinct states; the writer gate stays off until the rollout
owner has verified the complete consumer path.

Disposable synthetic acceptance must compare sent bytes against raw provider
user text for Claude terminal and Codex app-server/terminal, covering start,
continuation and post-compaction readback. Modeled transport/fixture checks
are not proof of that live acceptance. No shared desktop or device resources
are required by the codec tests.
