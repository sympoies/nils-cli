# Send v1

`agent-session send <id>` delivers literal text, named keys, and single printable keys to one live
managed terminal. The JSON envelope remains `cli.agent-session.send.v1`.
[Session lifecycle operations](../runbooks/session-lifecycle.md) describes the
existing unguarded input and submission behavior.

Before writing text or keys, even without optional guards, the CLI checks the
selected tmux session's ID, state directory and runtime launch ID against the
record. A mismatch or missing launch ID refuses input. The process snapshot
used for deletion is unnecessary for this check. The CLI never searches the
calling shell's socket for a match. This observation and the write are separate
tmux operations.

## Codex conversation switches

A visible Codex conflict banner means another app has the conversation open.
In both tmux and app-server sessions, text, printable keys and Enter fail
before input with `session-terminal-input-read-only` (exit 1). The error reports
`pasted: false` and `submitted: false`. Use the session that owns the conversation.

For a terminal send of `/resume <id>` with one Enter to Codex app-server,
`submitted` requires a change to the requested conversation on the same runtime.
The command gets one Enter. While the sender waits for the proxy to bind the
conversation, competing sends fail before pasting or pressing keys with
`conversation-resume-in-progress` (exit 1). Input becomes available again when
confirmation finishes, times out or the sender exits. Check which conversation
is active before sending again.

Automatic app-server mailbox wakes also wait during confirmation. A queued
wake keeps its attempted and notified generations. If the controller already
claimed the wake, a refusal before the native write lets the same generation
retry against the current binding. A missing acknowledgement after a possible
write leaves the attempt unconfirmed and prevents automatic replay.

If the switch cannot be confirmed, the result is
`send-submit-unconfirmed` (exit 1), with `outcome: "unverified"`,
`enter_presses: 1` and `retryable: false`. Check the active conversation before
retrying. The previous binding or a cleared composer alone cannot prove a switch.
This does not enable slash commands on the guarded native transport.

## Archive sender

`send --sender LABEL` supplies the optional `who` label on a matching archived
user prompt. The source is `send`. Use 1–64 ASCII letters, digits, dots,
underscores or hyphens. Invalid or credential-shaped labels fail with
`invalid-sender` before delivery. Keep secrets and prompt text out of the label.
It grants no authority and changes no delivery guard.

## Printable picker keys

The CLI `--key` also accepts one printable Unicode character, such as `s` or
`1`. It sends a typed literal key rather than bracketed-paste text. Named keys
retain their existing meaning and completion candidates. Empty values,
multiple characters, control characters, and unknown multi-character key names
are rejected. The HTTP/WebSocket named-key contract is unchanged.

Here, printable means a single non-control Unicode character. Unicode format
characters, including U+200B and U+202E, are accepted and typed literally.

A send containing any printable key always enables `--require-idle` for the
whole request, including earlier named keys. It checks runtime identity,
provider activity and pending ingress before delivery and again before each key.
Busy, blocked, unknown, pending, unsupported, and unobservable sessions refuse
without initial input. `--allow-blocked` cannot override this requirement.
These are the same observational guards and race limits described below.

Printable keys use tmux literal mode with command separators escaped. The
success receipt includes the supplied character in `data.keys`; it confirms
transport, not a provider setting change. Inspect the provider before and after
with `glance` to verify model and effort. No provider menu is inferred and no
configuration file is written by this operation.

## Managed Claude conversation checks

Guarded sends and both mailbox transports check the current runtime's hook
observation against the bound conversation, including runtime-scoped digests.
A mismatch refuses with `send-identity-mismatch` even if the bound conversation
is idle. An unreadable or invalid observation refuses with
`send-identity-unobservable`. Missing observations and observations from a
previous runtime leave the other checks in force.

A focused fork also blocks delivery. Key-only and paste-only sends require a
successful pane capture to rule it out. Admission refusal leaves the delivery
claim available. A switch after paste stops Enter and cleanup keys. The error
reports the paste and leaves the remaining input unverified. These checks
are observational (`atomic: false`).

## Claude submitted-paste ownership

A Claude text send with exactly one `enter` requires an observable empty composer
before paste, including a plain send or a send carrying only a runtime guard.
A pre-existing paste placeholder refuses with `observation: "paste-placeholder"`;
owner input is preserved. Text-only composer editing keeps its existing behavior.

Before a plain send presses Enter on a multi-row literal, it checks the visible
rows for conflicting input and reads the logical lines with `capture-pane -J`.
A soft wrap can submit when those lines match the paste. If the joined read
fails or an extra line remains, the send refuses with `send-composer-mismatch`
and withholds Enter. The send never infers a soft wrap from row width alone.

For [structured Claude text](serve-prompt-v1.md), the physical and joined
captures can each reveal a conflicting edit, including after a blank line.
A drawn wrap or blank line alone permits the first Enter after empty admission.
Retry and cleanup still require ownership proof.

After that empty admission, a lone `[Pasted text #N]` or
`[Pasted text #N +L lines]` belongs only to the current send. Before Enter, the
send verifies its runtime and the complete logical input: C-a reaches the start,
one Right crosses the atomic marker, Right/Left returns to the start, and Right
returns to the endpoint. Repeated matching cursor reads allow redraws to settle.
This proof rejects an owner suffix even when it is hidden by renderer padding.
A changed marker or adjacent owner input refuses without Enter.

If a plain send refuses before its first Enter, it checks the runtime and
composer again, even without an idempotency key. Cleanup can remove an exact
literal paste and must verify the result with a fresh read. A shared prefix
alone cannot establish ownership of mixed input. If the recheck no longer
matches and cursor navigation cannot prove ownership, cleanup sends no
Backspace.

The send uses bounded submission confirmation and never repeats the paste.
If its placeholder remains unconfirmed, cleanup repeats the same ownership and
navigation proof before one Backspace and verifies the resulting empty composer.
Unexpected input, identity changes and unobservable navigation are preserved and
reported through the existing cleanup details. Ownership is not retained across
sends or used to recover an admission-time placeholder. Codex behavior is unchanged.

## Opt-in continuation guards

```bash
agent-session send <id> --text-stdin --key enter --format json \
  --expect-runtime <launch-id> --expect-provider-session <provider-session-id> \
  --require-idle --require-empty-composer --idempotency-key <key>
```

Each option is independent:

- `--expect-runtime` matches the persisted runtime launch ID in addition to the
  live terminal checks.
- `--expect-provider-session` matches the persisted provider resume session ID
  for the session's provider. An absent binding cannot match.
- `--require-idle` requires no provider event ingestion queued behind the record
  lock. Terminal runtimes require provider-reported `waiting` activity and no
  current turn; missing, unknown, degraded, inferred, or console-only activity
  fails closed. Normal Claude completion hooks use `observed` confidence;
  observed and authoritative provider-hook evidence are supported. Supported
  Codex app-server runtimes verify the exact attached, loaded thread is `idle`
  through the native protocol. Outstanding activity attention still refuses,
  including when `--allow-blocked` is present.
  A stopped Claude turn can also use the structured provider idle or quiet
  Stop evidence described below.
- `--require-empty-composer` requires an observable empty composer before paste.
  A fresh draft is refused without paste or Enter. On screen-based terminal
  routes, an eligible stale draft uses [saved draft admission](stale-drafts-v1.md)
  before delivery; setting the bound to 0 preserves refusal. Supported attached
  Claude native notices preserve any human draft, stale or fresh, until the human
  clears it; they never stash or clear it. `--allow-blocked` cannot override guards.
- `--idempotency-key` accepts 1–256 bytes and claims one delivery attempt for
  the stable managed session, across CLI retries and runtime replacements.

Admission runs inside the session record lock. The terminal path below applies
unless the native continuation profile described later is selected. The guard checks run again
between loading the private tmux buffer and pasting it. The durable key is
claimed and synced, including its parent directory, before any pane input.
A final admission check follows persistence. No refused admission pastes or
presses keys. A provider event waiting for the record lock advertises ingress;
short, nonblocking guard probes detect it without dropping that event.

For a guarded text-and-Enter submission, send waits for paste settlement and
then requires the composer to contain **exactly** its own text, rechecks
identity and requested idle state, and presses Enter. After an empty-composer
admission, an empty composer or a visible strict prefix of the first paste can
mean the paste is still arriving. The guard waits within the terminal
observation budget and requires complete proof before Enter. A readable
conflicting draft still refuses immediately. A transient capture retry and the
cursor proof for a complete wrapped layout have separate bounds.

If the exact paste remains, one swallowed Enter may be retried within a fifteen-second terminal observation
budget, with all guards rechecked before the retry. Native continuation keeps
its existing four-second budget. After an accepted Enter, verified absence of
that exact terminal runtime also confirms `submission.outcome: "submitted"`
(for example, `/exit`); no further Enter or cleanup is attempted. An unreadable
pane or unknown runtime status alone does not confirm submission. If a turn
starts or the composer changes after paste, it refuses without Enter. It
then attempts to remove only the text it pasted and verifies the result.

Claude plain text-and-Enter sends also use the fifteen-second terminal budget,
including the cursor proof for an owned opaque paste and confirmation after
Enter. Owned opaque-paste cleanup has a fresh fifteen-second budget, with up
to two seconds per cursor position to obtain two stable observations. Pane and
identity observations retain their one-second command cap and identity fences.

An exact paste can be removed; with Claude, a provable countable-cell paste
prefix can also be removed when admission required an empty composer and an earlier
post-paste observation saw exactly the pasted text before the conflicting edit.
Unreadable input is preserved. For a Claude send that required an empty composer,
a tmux call that times out before the delete key does not end the cleanup: it
starts again from the ownership proof until its budget ends. The delete key is
sent at most once. Stuck and unverified submissions use the same
cleanup path as post-paste guard failures. Post-paste refusal is distinct from admission refusal: it carries
`pasted: true` and `cleared`. When `cleared` is `false` the pasted text may
remain in the input, and the outcome stays unknown to callers.

## Workflow label precondition

`agent-session send ID --expect-label KEY=VALUE` requires an exact match on
the destination's local session record before writing terminal input.
`agent-session message send --to ID --expect-label KEY=VALUE` makes the same
comparison before committing a local mailbox message.

The workflow that owns the assignment sets or rotates the value on the
destination host using its private session state:

```bash
agent-session metadata set-label "$SESSION_ID" assignment=handoff-42
agent-session send "$SESSION_ID" --expect-label assignment=handoff-42 --key escape
```

Set a fresh value for each assignment. Rotate the old holder's value before
publishing the new assignment to senders. The session record stores up to
32 non-secret labels in `send_labels`. A key is 1–64 ASCII characters, starts
with a lowercase letter, and contains lowercase letters, digits, dots, hyphens,
or underscores. Values are 1–256 UTF-8 bytes without control characters.
The setter operates on an exact session ID and returns the ID and label key.

The setter and the receiver take the same destination record lock. The
receiver resolves a unique destination prefix to the canonical ID and holds
that ID's lock from comparison through terminal delivery or mailbox commit.
A missing or different value exits `75` with `send-label-mismatch` before
terminal input or enqueue. The error does not include either value. Invalid
assignments exit `64` with `send-label-invalid`. A matching label permits
the usual delivery checks, and omitting the flag retains the usual behavior.
The label comparison is atomic with respect to the setter. The observation
limits below still apply to terminal and provider state.

An explicit `--to-machine` naming the local machine uses the local mailbox
transaction. A different machine uses the
[federated conditional send](coordination-federation-v1.md#conditional-send).
A destination resolved as a service reply
exits `69` with `send-label-unsupported` before outbox creation. A retained
successful mailbox receipt replays for an identical request even after a
rotation. Changing the expected label while reusing that idempotency key
returns the usual key conflict.

## Observation limits

These terminal checks report `data.guards.atomic: false` on guarded success.
Guard refusal details also carry `atomic: false`. They are submission-time
observations, not an atomic compare-and-submit operation. A human keystroke or
provider turn can still race the interval between the final observation and
paste, Enter or cleanup keys. Cleanup cannot exclude simultaneous human edits
between its observations and keys. A native atomic provider operation is tracked separately in
[#2374](https://github.com/sympoies/nils-cli/issues/2374).

A `send-composer-unobservable` refusal reports `error.details.stage` (`admission`,
`claimed`, or `submit`) and `error.details.observation`. Observation reasons
are fixed tokens: `capture-failed`, `pane-unparsable`, `composer-not-located`,
`region-not-single-row`, `footer-dialog-hint`, `queued-hint-not-admitted`,
`paste-placeholder`, `suggestion-literal-unstyled`, `row-unrecognized`, and
`paste-not-verified` (a known paste's cursor or ownership proof failed).
The latest captured pane's reason survives a later capture failure during the
bounded retry interval; `capture-failed` applies when no pane was captured.
Post-paste cleanup preserves the failed observation's stage and reason; its
`remaining_input` describes the later cleanup observation. An empty remaining
input does not establish that admission refused before paste. These details
never include capture bytes, composer text, hyperlink targets, or raw errors.

Idle and composer observations support Claude Code and Codex tmux runtimes,
including supported Codex `codex_app_server` profiles with their managed tmux
pane. App-server idle is native; composer capture remains a separate signal.
The provider reports a loaded thread that is not running and has no pending
request as `idle`, or as `systemError` after an error event until its next turn
starts; both admit a guarded send. `active` refuses with `send-session-not-idle`,
and a thread that is not loaded, has no status or reports an unknown status
refuses with `send-idle-unobservable`.
Unknown or invalid app-server profiles and other providers or runtime kinds
fail closed for these checks. Exact composer
verification supports an unambiguous, single visible input line.

Native `send-idle-unobservable` errors identify the failed observation with
`error.details.native_idle_reason` and a one-line `error.hint`. Reasons are a
closed set; raw provider errors, unknown status strings, thread ids and socket
paths are never copied into these fields:

| `native_idle_reason` | Failed observation and recovery |
| --- | --- |
| `runtime_construction_failed` | The local observation runtime could not start; check process and file-descriptor limits. |
| `connect_failed` | The app-server socket or WebSocket handshake was unavailable; restart the session. |
| `initialize_failed` | App-server initialization failed; restart the session. |
| `observation_deadline_expired` | The connection/initialization budget expired; inspect app-server health and restart if it persists. |
| `loaded_list_rpc_failed` | The loaded-thread RPC failed or timed out; inspect app-server health and restart if it persists. |
| `thread_read_rpc_failed` | The thread-state RPC failed or timed out; inspect app-server health and restart if it persists. |
| `thread_not_loaded` | Status was the provider's `notLoaded`; restart the session to reload its conversation. |
| `thread_status_missing` | Status was absent or not a string; check the configured app-server version before restarting. |
| `thread_status_unknown` | Status was an unrecognized string; check the configured app-server version before restarting. |

The diagnostic is present on shared admission and retained-client native
checks, including the recheck after the key claim. It changes no admission
decision: `idle` and `systemError` admit, `active` refuses as busy, and
unverifiable identities retain their identity refusal codes. A refusal after
key claim still consumes that key; hints do not authorize automatic replay.
Non-native idle/activity and pending-ingress observation failures do not carry
this native diagnostic.

With Claude and Codex,
a known single-line paste may also wrap across visible rows after
empty-composer admission. The entire region must uniquely match the paste;
cursor observations must prove its logical start, character count, and end
before Enter. Every character must be one cursor step one or two cells wide,
so wide (for example CJK) text counts steps in characters and endpoints in
cells. Padding and omitted word separators alone are insufficient proof.

For Codex terminal sends, `--require-idle` with text and exactly one Enter
requires an empty composer before paste even without `--require-empty-composer`.
In that case a draft blocks the paste without being saved or cleared. The
wrapped proof above requires matching horizontal rules immediately above and
below the active input, as drawn by Codex CLI 0.180.0. If the proof fails,
cleanup cannot use joined rows to authorize deletion.

When the terminal itself soft-wraps a Claude line, continuation rows can
start at column zero. The guarded send checks the physical rows against the
known paste and requires a joined tmux capture (`capture-pane -J`) to show
the same single line, including real spaces across the break. This proof
rejects trailing whitespace and hard line breaks. It repeats alongside
cursor checks before Enter or counted cleanup. A failed submission can
therefore leave a verified empty composer or a retained paste that
`attempt status --text-stdin` can identify as `wrapped_match`. Explicit
recovery repeats the active proof. If observations remain unavailable,
the refusal reports uncertainty and leaves the input alone.

Both providers' captures may omit final logical ASCII spaces as well as spaces
at word wraps; the cursor endpoint must still include every pasted cell.
Claude's padding normalization does not remove those cells from the known
paste's cursor proof. Each proof uses the active provider's composer region,
including when another provider's prompt appears in scrollback. Both providers
verify the actual logical end: Right then Left must return to N-1, then Right
must restore N. An invisible owner-appended blank cannot be admitted as part of
the paste's expected prefix.
Changed drafts, uncertain navigation, and styled wrapped suggestions refuse.
Dialogs, unknown layouts, other wrapped/multiline input, opaque long-paste summaries, and
unstyled placeholder text such as `Ask Codex to do anything` are unobservable.

Claude's composer is the box between its last horizontal border and the one
above the input row. A top border that carries a session title keeps only the
dashes the title leaves, so a long title can leave none: such a border starts
with the title and ends in a lone dash after a space. It opens the box only
when no full border already does, so rows of a draft never open it.

Guard captures use `tmux capture-pane -p -e -N -T` to retain occupied spaces
and exclude unused terminal cells.

Native placeholders and dynamic suggestions in either supported harness count
as empty only when every non-space input character carries dim styling (SGR 2),
the input neither begins nor ends with whitespace, and at least one character
is present. Claude styles each suggestion word on its own, so unstyled ASCII
spaces between dim words are part of the suggestion. Claude writes spaces after
its input up to the pane width in every capture, so unstyled trailing ASCII
spaces are renderer padding and not input; typed trailing spaces cannot be told
apart from it. Plain or partially dim suggestions remain drafts; fixed startup
hints without full dim proof are unobservable. Other whitespace drafts,
queued-message hints and opaque paste summaries never count as empty. Unsupported styling sequences fail closed. Grey color alone is not
treated as proof; a provider layout without distinguishable dim styling remains
unsupported. Placeholder content alone is never inferred empty.

For both supported providers, well-formed OSC-8 hyperlink metadata terminated
by BEL or ST is accepted without changing visible caption text or SGR state.
Each metadata
payload is bounded to 4096 UTF-8 bytes. Other OSC commands, malformed escapes
and screen-mutating controls remain unobservable. Extra composer rows are not
collapsed into empty input. Codex whitespace-only drafts remain nonempty;
hyperlink metadata never substitutes for dim proof or hides visible caption
text. Only [stale draft admission](stale-drafts-v1.md) uses the Codex cursor
to separate trailing blanks from typed spaces. Ordinary paste comparisons
still require the captured bytes.

A Claude input row on the first row of the capture has no opening rule in view.
When its one closing rule is directly below it, that box is read as usual, so a
suggestion is empty and a draft is a draft. A first-row choice, a multi-row
input, a dialog footer, or a capture without exactly that one closing rule stays
unobservable.

The screen reader is frozen. It is not widened for a new render form: a pane
shape it does not recognize stays a typed refusal. A recorded corpus of
sanitized or derived panes, with escape bytes intact, pins what the reader
returns for each, and runs in the normal test suite. A case is added only from
a sanitized real capture or from a named edit of one. The corpus is not proof
for provider builds it does not hold.

A guarded single-row text-and-key send drops trailing line breaks before paste.
Other guarded terminal sends refuse inner line breaks with `send-text-multiline`,
except for Claude prompts admitted with an idle-ready boundary and an empty
composer. That path checks bracketed-paste mode at the tmux paste, then verifies
the logical and physical composer rows and cursor in one observation before Enter.
It refuses control characters and unprovable layouts without submitting.

The guarded post-paste check uses the full visible text, rather than the
unguarded submission classifier's prefix matching, ignoring only Claude's
renderer padding. A hidden draft cannot be discarded to make this check pass.

## Native Codex continuation profile

A supported app-server text submission with exactly `--key enter` and both
`--require-idle` and `--require-empty-composer` uses native dispatch. Partial
flag selections retain their existing terminal transport; this is route
selection, never a fallback after failed native admission or delivery.

The native path preserves terminal runtime markers, durable provider identity,
pending-ingress and attention checks, and the independently observable empty
TUI composer. An idle provider thread does **not** prove the attached TUI has
no unsent draft. Unknown, whitespace-only or text drafts remain refused. No
new layout or styling is assumed observable merely because the runtime is
app-server bound.

The session-record lock covers admission and dispatch through the acknowledged
turn ID. It is released before observing input history, so synchronous provider
hooks can acquire it and allow the submitted input to become visible. All
record writes finish before release; confirmation never rewrites an older
record over provider updates. Before returning success, the sender reacquires
the record lock within the same budget and revalidates runtime and provider
identity. A replacement or unavailable identity leaves the receipt unconfirmed.

The existing nonblocking input/account mutation gate remains held through confirmation. A pending next-account intent still
fences the new input. The key is durably claimed before one native
mutation; admission is repeated after claiming. There is no tmux buffer,
paste, Enter, composer clearing, or delivery retry on this path, including
when confirmation fails. Concurrent human typing can still race observation;
`atomic: false` remains accurate.

Ordinary prompts use `turn/start`. Success requires an acknowledged turn ID
and observation of the exact input in that turn of the same thread, within
the existing four-second send budget. History reads are bounded by the
app-server WebSocket message cap; unavailable or oversized history cannot
confirm delivery. No execution success or eventual delivery is implied.

A payload whose trimmed content is exactly `/compact` uses
`thread/compact/start`, including a trailing stdin newline. Its success means
**compaction start was acknowledged**, not compaction completed. The caller
must observe confirmed completion before issuing a continuation. Other leading
slash commands refuse with `send-native-command-unsupported`; they are never
silently converted into model prompts or delivered through a terminal fallback.
The authenticated conversation v2 route separately sends owner slash commands
through guarded TUI input; see [owner command admission](serve-prompt-v1.md).
This does not change the CLI native `/compact` profile or generic input authority.

Native success adds `native: { "transport": "codex_app_server",
"confirmation": "input_observed" | "compact_started" }` and reports
`submission.outcome: "submitted"`, `submission.enter_presses: 0`. `keys`
retains the requested logical keys; no physical Enter was pressed.

A claim records metadata under a hashed filename in the stable session state;
it does not store the raw key or prompt. It has no expiry and is independent
of runtime generation. Every outcome after claim creation retains the claim,
including paste failure, guard refusal, timeout, crash, and an unverified or
stuck submission. A retry with that key refuses; it does not replay success.
This guarantees at most one delivery attempt, not eventual delivery. Inspect
uncertain outcomes before choosing a new key. Deleting the session state also
ends its deduplication history. Persistent storage must honor file and
directory synchronization for restart durability.

### Read back a guarded attempt

```bash
agent-session attempt status "$SESSION_ID" --expect-runtime "$RUNTIME_ID" \
  --idempotency-key "$OPERATION_KEY" --format json
```

This read-only command returns `cli.agent-session.attempt.status.v1` with the
resolved session `id`, requested `runtime_id`, and one of the following
outcomes.

| Outcome | Required evidence | Caller action |
| --- | --- | --- |
| `submitted` | A bound native acceptance, a unique matching Codex client message and its matching input on the same provider thread and runtime, or agy provider work on the exact prompt, also after the send stopped waiting. | Do not send again. Compaction acknowledgement proves start only. |
| `not_submitted` | The claimed attempt ended before it could submit, or the bound native notice module attested a drop. | Check `composer` before any new attempt. |
| `unknown` | The evidence is missing, unfinished, ambiguous, or belongs to another runtime. | Do not retry. |

For agy, `unknown` includes `code` when the turn of the prompt ended without
provider work: `agy-no-provider-work`, or `agy-quota-exhausted` with
`resets_at` (RFC 3339, or null when agy names no reset). The prompt reached
agy, so this is not `not_submitted`, and the key stays consumed. An `unknown`
without `code` can still become one of these results or `submitted` while the
same bridge runs. See
[late settlement](agy-provider-design.md#late-settlement).

`not_submitted` includes `composer: "exact" | "wrapped_match" | "occupied" | "absent" | "unknown"`.
The JSON field `unsubmitted_attempt` is true for `exact`, `wrapped_match` or
`occupied`, or for `unknown` when the latest retained attempt records a paste. `exact` is a byte-for-byte single-row read. `wrapped_match` means
the wrapped layout agrees with the input supplied using `--text-stdin` and
that input matches the stored digest. Both require the original detached
terminal binding and record.

`occupied` is a text-free signal for the latest retained pre-Enter attempt
when the same runtime's composer is observably nonempty. Callers can also
read `unsubmitted_attempt: true` from live board and JSON list rows without
the key. The signal also flags a possibly stranded paste when the composer cannot be observed.
Unkeyed guarded sends and Claude structured prompts retain a content-free, runtime-bound signal as well;
it clears when the composer is observed empty or a later send is confirmed. This signal does not
authorize a retry or recovery. Keyed recovery requires the exact input proof and detached pane fence.

`absent` means the attempt did not paste or the composer is observably empty.
Different supplied input or an unobservable layout yields `unknown` composer
evidence. Output contains only identity and outcome metadata.

A tmux acknowledgement, a disappeared paste or pane, a transport timeout, idle
state, and unchanged context usage give no per-attempt submission proof. A
terminal Enter that might have reached tmux remains unknown in the absence of
such proof. Unkeyed calls and preclaim refusals leave no read-back record.
Existing preclaim rejection receipts report their own admission result.

The claim stays in the stable session's state with no time-based expiry.
Read-back is scoped to the requested runtime launch, generation, and provider
session. Runtime replacement never releases the key. Missing, unreadable, or
pre-read-back claims give `unknown`; retained correlated provider evidence is
available only as long as the owning runtime can still read it. The native
notice ledger keeps its existing retention. Deleting session state removes
the claim. Run the command on the owning host with its state directory and
local provider socket. Use the established remote transport to invoke the
command on a remote owner. The `--host` option sets the host label. Treat an
unreachable owner as unknown.

#### Recover exact retained terminal input

```bash
agent-session attempt recover "$SESSION_ID" --expect-runtime "$RUNTIME_ID" \
  --idempotency-key "$OPERATION_KEY" --format json
```

Recovery is an explicit one-shot operation. It requires the original keyed
terminal text-and-Enter attempt to have stopped before its first possible Enter.
It rechecks claim, identity, terminal attachment, exact input, provider idle
and ingress, permission, restart, and account guards under the session lock.
For a wrapped paste, pipe the original input into `attempt status` or
`attempt recover` and add `--text-stdin`. Recovery repeats the complete
wrapped cursor proof before Enter. The attempt record retains the digest of
the original input.

A replaced pane or a changed draft refuses. Recovery sends one Enter to the
retained composer without pasting or clearing input. Direct tmux input outside the
managed session API is outside this guard. Claude and Codex native notices
do not paste into the terminal.

The original key remains claimed. The command durably consumes the recovery
before sending Enter. A successful transport write returns
`recovery_enter_sent: true` and `outcome: "unknown"`. Delivery may still be
uncertain, so neither a second recovery nor a new send is authorized by that
result. If an attempt reports both proven non-submission and absent input,
submit again only with a fresh key and the normal idle and empty-composer
admission guards.

### Native Claude notices

Only the internal notice-envelope route can use the managed Claude module.
An ordinary `send`, including one whose text resembles a notice, retains its
existing behavior. Gate-enabled fresh launches, resumes and restarts on a Claude Code release in
the tested range of the notice spec mount the module; other versions and
existing runtimes without it keep the unsupported notice admission boundary. There is no new flag, compatibility
mode, runtime injection or terminal fallback.

The native notice input is the complete LF-only UTF-8 envelope, at most 16 KiB.
Its spaces and final LF are never trimmed. Identity, idle, pending-ingress,
account and used-key checks remain. The supported attached notice route uses
the fresh module authorization's `prompt.read` result (empty text, cursor zero)
as its composer fact, bound to the current offer, nonce, module and
runtime/provider identity. It does not require an additional screen-empty
verdict. The module reads again immediately before submit; a late human edit
causes no submit or clear, retains the consumed attempt and never switches to
terminal text. A fresh native handshake is required before durable
key/operation consumption, and consumption is synchronized before text release.

An occupied native composer refuses with `authorization-composer-not-empty`;
the daemon defers its queued notice as `recipient-composer-not-empty` without
consuming the generation. Native notices do not run screen-based stale-draft
repair or update its timer. A stale human draft still requires human clearing.

The record lock is released before native
API entry so required hooks can run; no record writes occur while it is
released. Confirmation reacquires and checks identity in the same original
Claude send budget, without renewing it.

Success requires the exact returned input and one exact newly appended provider
row bound to that operation. It reports `native: { "transport": "claude_mod",
"confirmation": "notice_row_observed" }`, `submission.outcome: "submitted"`,
`submission.enter_presses: 0` and `guards.atomic: false`. No tmux input buffer,
paste, Enter, draft filling or clearing is used. A concurrent human edit remains
the human's input, even if it makes the notice unconfirmed.

Every postclaim drop, mismatch, unknown result, identity change or timeout keeps
the claim and returns `notice-native-unconfirmed` with unknown submission. It
cannot become the safe `notice-transport-unsupported` admission receipt, and no
error triggers replay or plain fallback. Expiry bounds local authorization and
confirmation; it does not cancel an already authorized remote provider call or
promise that it cannot complete later. See [session notices](session-notices-v1.md)
for the initial persistent metadata bound and consumer rollout requirements.

## Opt-in native diagnostic trace

`AGENT_SESSION_GUARDED_TRACE_FILE` enables a private timing trace for a supported
app-server send with both idle/composer guards and exactly one logical Enter.
Without the variable, no trace file is created. It is diagnostic only: admission,
locks, the four-second budget, dispatch, deduplication, output and exit codes
retain their existing behavior. It never retries input or supplies a fallback.

The value must name a new absolute file under a canonical, existing directory
owned by the caller with no group/other permissions (for example, mode `0700`).
Symlink ancestors, a symlink target, existing files and unsafe parents are
refused for tracing. Creation uses mode `0600` and does not overwrite evidence.
Invalid paths or diagnostic write failures leave the send outcome unchanged;
a missing, empty or truncated trace is incomplete evidence.

Events are buffered in memory and written once after the send releases its
record/account locks. The JSONL schema is `agent-session.guarded-trace.v1`, with
at most 256 records; the last is `trace_truncated` if that bound is reached.
Every record has a fixed `stage` and monotonic `elapsed_us`, relative to trace
activation before record-lock acquisition. Record-lock wait/acquisition and
send-budget start delimit the admission timeline. File setup precedes this
clock. The record-lock wait is this send's wait, not a provider hook's wait.

RPC records use a trace-local numeric `request` shared by the request/response
pair, a fixed `method`, optional `include_turns`, request-time `remaining_us`,
and a fixed response `outcome`. Methods are `connect`, `initialize`,
`loaded_threads`, `thread_read`, `turn_start` and `compact_start`. Outcomes
include `ok`, `timeout`, `unavailable`, `rejected`, `deadline_expired` and
`cancelled` (an unfinished nested request dropped by its enclosing operation).
Response time means the correlated RPC response was received, not delivery
confirmation. A `turn_acknowledged` record classifies validity of the returned
turn identity. Input observations report `observed`, `not_observed` or `invalid`
and optional thread/turn/text equality booleans. Missing fields remain unknown;
no raw identity, input, composer, history, credentials, path or provider error
text is persisted. Observation results do not relax exact-input matching.

A diagnostic run uses the same guarded command and one fresh operation key:

```bash
# Configure these values for the scheduled disposable session.
# TRACE_DIR must be an existing canonical absolute directory owned by the caller.
chmod 700 "$TRACE_DIR"
AGENT_SESSION_GUARDED_TRACE_FILE="$TRACE_DIR/native-send.jsonl" \
  agent-session send "$SESSION_ID" --text-stdin --key enter \
  --expect-runtime "$RUNTIME_ID" --require-idle --require-empty-composer \
  --idempotency-key "$OPERATION_KEY" --format json < "$INPUT_FILE"
```

Retain the trace privately with the JSON send receipt and version binding.
Publish only reviewed classification/timing/equality metadata. An unconfirmed
receipt still retains its key; neither a missing trace nor later provider
completion permits another send. Hook dispatch and hook lock-wait timings are
not collected here; retain them as unavailable rather than inferring them from
RPC timing or a later completion. The separate read-only `agent-session diagnose`
bundle provides control-plane classifications, not an RPC or hook-wait trace.

## Output and exit codes

Unguarded sends keep their existing output, submission retry behavior, and
exit codes, except that a positively recognized open selection menu refuses
literal input with `send-dialog-open` before any pane write. Guarded success
adds `guards: { "atomic": false }` to JSON;
the native continuation profile also adds the optional `native` receipt above.
Text output retains the existing rendering. No raw key or composer text is
included in refusal output. Use `--format json` to consume `error.code` and
`error.details` without parsing prose. When a positively recognized dialog is
what the pane shows after the submitting Enter, the report adds
`submission.open_dialog` (currently `"selection-menu"` for the Codex `/new`
worktree menu), so an `unverified` outcome names the dialog that is open.

| Exit | Meaning |
| --- | --- |
| `0` | Input delivery completed; inspect `submission.outcome` where present. |
| `1` | Guard refusal, persistence failure, stopped runtime, or delivery failure. |
| `64` | CLI usage error, including an empty/oversized idempotency key. |
| `65` | Invalid session data or another existing data-contract refusal. |
| `75` | The expected workflow label is missing or differs. |

| Reason (`error.code`) | Meaning |
| --- | --- |
| `send-identity-mismatch` | Expected or live runtime/provider identity differs. |
| `send-identity-unobservable` | Runtime identity or terminal markers are unavailable. |
| `send-label-mismatch` | The destination's workflow label is missing or differs. |
| `send-label-invalid` | The workflow label assignment is malformed. |
| `send-session-not-idle` | A provider-reported phase or current turn is not idle. |
| `send-provider-event-pending` | Provider event ingestion is queued/in progress. |
| `send-idle-unobservable` | Provider-reported activity or ingress status cannot be observed. |
| `send-completion-evidence-missing` | A Stop lacks completion or admissible fresh provider idle evidence; inspect activity status and retry only a preclaim refusal. |
| `send-composer-not-empty` | A visible draft exists before paste. |
| `send-composer-unobservable` | The composer cannot be read exactly. |
| `send-composer-mismatch` | After paste, the composer differs from the submitted text. |
| `send-dialog-open` | The pane shows a positively recognized selection menu (for example, the Codex `/new` worktree menu): literal text would be dropped and Enter would answer the highlighted entry. Refused before paste (`details.dialog = "selection-menu"`, `safe_to_retry: true`); answer with named special keys. |
| `send-text-multiline` | Guarded multiline text is unsupported on this path or contains unsafe controls; refused before paste. |
| `send-bracketed-paste-unavailable` | The pane has not enabled bracketed paste; enable it or send one line. |
| `send-multiline-target-unverifiable` | The multiline paste target cannot be safely identified. |
| `send-multiline-paste-unobservable` | The paste result is uncertain; inspect the composer before retrying. |
| `send-guard-observation-timeout` | The bounded guard observation budget expired, or before pasting a Claude prompt that does not fit one row of the pane, one measured tmux round trip showed the wrapped-paste proof cannot finish in the remaining budget. Nothing was pasted; retry. |
| `send-guard-unsupported` | The provider/runtime cannot perform a requested observation. |
| `send-idempotency-key-used` | This stable session already contains the delivery claim. |
| `send-idempotency-persist-failed` | The claim could not be durably written; no input follows. |
| `send-invalid-idempotency-key` | The key is outside the documented length bound. |
| `send-native-command-unsupported` | The native continuation profile cannot execute this slash command; no input follows. |
| `agy-login-expired` | Renew the access-only login before sending. The bridge wrote no prompt. |
| `agy-worker-unsettled` | The worker whose login expired is not proved to have ended with its commands. The refusal precedes the claim (`safe_to_retry: true`): no prompt was written and the key stays free. The state clears when the old worker has exited and its commands have ended; the next send checks this. If it persists, stop and resume the session. |
| `agy-no-provider-work` | The ACP turn ended without agent work, including an executor login error alone. The key stays consumed. Inspect the recipient before requesting another turn. |
| `agy-quota-exhausted` | The ACP turn had only a quota error. `details.resets_at` is the RFC 3339 reset time, or null when agy names none. The key stays consumed and nothing is sent again automatically. |
| `send-native-unconfirmed` | Native dispatch or subsequent exact-input confirmation is uncertain; the key is retained. For a keyed agy send that can still settle, `hint` names the `attempt status` command that reads the later result. |
| `send-submit-stuck` | Text remains after at most two guarded Enter presses; the claim is retained. |
| `send-submit-unconfirmed` | Pane observations cannot prove submission; the claim is retained. |

After a Stop without provider completion, a later accepted provider completion
restores ordinary waiting state. A Claude terminal can also recover guarded
admission from its structured provider observer: `claude-agents.v1`, rule
`claude_agents_idle`, projection `waiting`, observed after the latest accepted
Stop, at the exact runtime launch, generation and activity revision. The
observation must be less than 30 seconds old and cannot be future-dated. The
stored provider-hook turn must still match that Stop, with observed confidence
and no pending attention, open tool call, or intervening accepted event. When
the stored idle observation is missing or expired, preclaim admission requests
a bounded provider sample.

After 300 seconds of quiet, a Claude Stop may also admit guarded input when it
is bound to the exact turn and conversation and reports an empty background task list. Open tools, pending activity or
attention, and conflicting provider evidence prevent this admission.
See the [turn-state contract](../turn-state-contract.md#normalized-turn-event).

After claim, age alone does not revoke the proof admitted by this same bounded
send attempt. Claimed and submit checks still require the exact admitted runtime,
generation, revision, turn and Stop, with the admitted idle evidence and no
pending ingress. A newer idle sample may replace the sample at that same
binding. A backwards or future sample, busy provider, attention, newer work,
or changed binding refuses.
The ephemeral proof never transfers to another attempt or releases a consumed
key. Post-claim refusals require the per-attempt read-back above before any recovery.

This recovery authorizes only the guarded send. It leaves the uncertain turn
outcome, stored activity and completion history unchanged. Identity, pending
ingress, composer ownership, native notice authorization and idempotency guards
still apply. A human draft is preserved by the notice route. Ordinary sends
retain their separately configured saved-draft admission behavior.

Without sufficient evidence, unknown stopped activity returns the typed
`send-completion-evidence-missing` refusal. Callers may retry with the original
idempotency key only when `error.details.safe_to_retry` is explicitly `true`:
this indicates admission refused before a claim or pane input. Guard refusals
at `claimed` or `submit` report `false`; missing retry metadata never authorizes
replay. After Claude's five-minute completion evidence window, the refusal
includes `error.details.reason: completion-evidence-stalled`. The notice queue
returns that refusal to the caller. It retries safe busy and transient
missing-completion refusals.
Later idle evidence never releases a consumed key or retries an uncertain
submission. Use per-attempt read-back for an outcome after claim creation.

Observation refusals include the failed `guard` and `stage` (`admission`,
`claimed` for the recheck right after the idempotency claim, or `submit`),
`atomic: false`, and whether paste preceded the check. Existing
session/runtime and I/O failure reasons still apply. A nonzero exit after
claiming must never be treated as permission to resend the same delivery,
except under a new key when the details report `not_sent: true` (see below).

For a CLI refusal with `pasted: true`, read `error.details.draft_status`
even when the command used no idempotency key. The error code and exit status
describe the failure and do not tell you what remains in the composer.

| `draft_status` | What cleanup verified | Caller action |
| --- | --- | --- |
| `empty` | The composer was empty on readback. Someone may already have submitted the prompt. | Check for `not_sent: true` before starting another delivery. |
| `preserved` | Cleanup removed the owned prefix and verified the remaining suffix. | Leave the remaining draft for its author. |
| `indeterminate` | Cleanup could not verify restoration. A draft may remain. | Do not resend or press Enter automatically. Inspect the composer and check whether the prompt was submitted. |

Text output warns when cleanup is indeterminate. Only `not_sent: true` proves
that this send withheld Enter and removed the paste from an empty baseline.

A plain send that returns `send-submit-stuck` after attempting Enter leaves
the input in place. It reports `pasted: true` and `draft_status: "indeterminate"`
and warns against automatic resend.

A failure while the guarded send checks or presses its Enter adds
`pasted: true`, `cleared` and `remaining_input` to its details. This includes
`send-submit-stuck` and `send-submit-unconfirmed`, which attempt the same
identity-fenced cleanup. A failure to write the session record after Enter
does not include these cleanup details.
`cleared: true` means a fresh observation verified the expected restoration:
empty input, or the preserved suffix after removing this send's prefix.
`cleared: true` does not mean the composer is empty: consumers must read
`remaining_input`. `false` means restoration was not verified; the error message explicitly says
whether the paste remains or the input is uncertain. `cleared` concerns the
owned paste, so an identical copy typed by the user can remain as their draft.

`paste_removed: true` means that this cleanup read the pasted text and deleted
it. `cleared: true` with `paste_removed: false` means that the composer was
already empty, so somebody at the terminal may have submitted the prompt.

`not_sent: true` means that this send sent no Enter and removed its own paste. A
guarded send of one prompt and Enter reports it when any check before its first
Enter refuses, for example with `send-provider-event-pending` because a provider
hook is waiting, or with `send-session-not-idle`. A keyed claim then reads back
as `not_submitted`. The key stays consumed; the caller may deliver the same
prompt under a new key. Without this proof, or once an Enter may have reached
tmux, the field is absent. The claim then reads back as `unknown`, also when the
cleanup found the composer already empty. One exception: when a check before the
last one refuses and the cleanup leaves text in the composer or cannot read it,
the claim reads back as `not_submitted`, so that `attempt recover` can use it.
Only `not_sent` permits a new delivery. One race remains: a person can press
Enter between the cleanup's last read and its delete keys.

For structured Claude prompts, a post-paste `refused` receipt at send time needs
zero Enter attempts, a cleanup that removed the paste and a verified empty
composer. A composer that was already empty keeps the outcome `unknown`. An
observed suffix keeps the outcome `unknown` even if cleanup removed the whole
pasted prefix. A later [settlement](serve-prompt-v1.md#settle-an-unknown-receipt)
judges non-delivery on its own evidence.

During the existing paste-settlement interval, cleanup records whether an
exact-paste observation preceded the conflict. Without that observation, a
draft typed before the paste can share its prefix; mixed input is left intact
and ownership is reported as unverified. With that observation, prefix recovery
treats later input as an appended suffix. This remains an observational
assumption; simultaneous edits can still race the observations and keys.

Cleanup uses the known paste to match wrapped Claude rows, considering written
row-end padding and separator spaces omitted by word wrapping. A unique match
is required; arbitrary unknown rows are never reconstructed. Submission
admission requires an exact single row or the cursor-proven wrapped paste
described above. Exact single-row matches retain
Backspace-only cleanup, including the existing trailing-space comparison.

For Claude wrapped or proven-prefix input of one- or two-cell characters,
cleanup moves to the logical line start, verifies the first composer row,
moves right by exactly the paste's character count, and verifies the visual
endpoint, so a guessed wrap separator cannot consume a draft character. Input
and runtime identity are rechecked before a bounded repeated-Backspace command removes that prefix.
Navigation and deletion are allowed to settle within the cleanup budget;
only a fresh post-deletion observation can establish restoration.

Mixed input without proof of an empty admitted composer, mixed drafts with
zero-width or control characters, blank continuation rows, dialogs, unowned paste
placeholders, unexpected cursor positions and unreadable captures are
preserved and reported. Cleanup batches only the three identity variables it needs and pairs each pane/cursor read in
one tmux invocation, reducing subprocess round trips within the same budget.
An exact match on the existing Codex or non-ASCII path retains its
repeated-Backspace cleanup.

`remaining_input` classifies the last cleanup observation as `empty`,
`pasted_text`, `different_text`, or `unobservable`.
`paste_observed_before_conflict` states whether the earlier exact-paste read
succeeded; it does not claim atomic ownership. When observable,
`remaining_characters` counts the reconstructed input's Unicode scalar values
and `pasted_text_present` reports whether it contains the complete pasted text
as a substring, including any identical user-authored copy. These are
observations, not atomic guarantees; no composer content is returned.

Native refusal details always report `pasted: false`. `dispatched` indicates
that a native mutation was attempted; `acknowledged` records a valid provider
acceptance response. Before dispatch, `submitted` is `false`; after an
acknowledged turn it is `true` even if subsequent input confirmation fails;
without an acknowledgement it is `null` (unknown). None of these outcomes
permits reuse of the claimed key. Existing account and input-gate refusal
codes also apply.

## Stale draft admission

Screen-based guarded admission with `--require-empty-composer` may save an
unchanged draft older than the configured bound, then clear it through the shared cleanup path
before delivering input. See [saved stale drafts](stale-drafts-v1.md) for the
600-second default, disabling value 0, exact observation limits, durable event,
store bounds and read routes. Unobservable panes retain their refusal.
Supported attached Claude native notices do not use this repair: any native
human draft defers the notice until the human clears it. Ordinary terminal
stale-draft admission is unchanged.

### Hook input classification

A hook in a managed session can call `agent-session input classify --session
"$AGENT_SESSION_ID" --prompt-sha256 <sha256> --format json`, hashing the exact
UTF-8 prompt bytes reported by its provider. The caller's session capability
and runtime identity authenticate the query. `--capability-file` selects the
private capability file; otherwise `AGENT_SESSION_CAPABILITY_FILE` is used.
Records are scoped to the session and incarnation, eligible for five minutes
and capped at 128 per session. Expired records are pruned on the next access.

A matching record is consumed once and returns `source: agent-session`, its
`kind` (`send`, `notice`, `mailbox-wake`, or `revive`), and `injection_id`.
Otherwise the source is `unknown`: this is **not proof of human input**. A
queued injection may reach the provider after its record expires, and a second
hook or retry can see `unknown` after the first match is consumed. Provider
transformation of pasted text can also prevent a match; exact hook-visible bytes
have not been verified for every provider and input form. A notice marker alone
does not establish origin. Launch prompts and launch notices are recorded as
`send` and `notice`, respectively. The initial prompt after a conversation
clear is recorded as `send`. A session without a runtime incarnation has no
classifiable record.

A consumed record stays in the store until it expires, because an account
switch reads it as [delivery evidence](serve-accounts-v1.md).

Records are written before delivery. A failed or uncertain delivery can leave
an unconsumed record, and a text-only send can leave one while the text remains
in the composer. A human submission byte-identical to any unconsumed record
within the window can consume it and be classified as agent-session. Providers
that do not expose a submission origin cannot distinguish those observations.

Record storage failures refuse delivery and classification with
`input-origin-unavailable`. An invalid hash is rejected with
`invalid-prompt-sha256`; a caller identity mismatch returns
`input-origin-identity-mismatch`. For a corrupt per-session record, an operator
must stop the affected runtime and have the state owner remove its corresponding
`input-origin/<session-hash>.json` file under the state directory, where
`session-hash` is the lowercase SHA-256 of the UTF-8 session id. Keep the lock
file in place. This discards any pending classification evidence. Text output is the result object as JSON on
one line; JSON format wraps it in the standard CLI envelope. There is no
`--since` option; the fixed window controls eligibility.
