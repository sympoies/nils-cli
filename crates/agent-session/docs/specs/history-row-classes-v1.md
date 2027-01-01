# History row classes v1

Design contract for [#3225](https://github.com/sympoies/nils-cli/issues/3225),
[#3226](https://github.com/sympoies/nils-cli/issues/3226),
[#3228](https://github.com/sympoies/nils-cli/issues/3228) and, for the
`shell_command` class,
[#4623](https://github.com/sympoies/nils-cli/issues/4623) and
[#4782](https://github.com/sympoies/nils-cli/issues/4782). This design and its
[schema fixture](fixtures/history-row-classes-v1.json) precede runtime
implementation. They do not claim that a released daemon emits these fields.
The current routes, bearer authorization and cursor grammar are owned by
[Serve history v1](serve-history-v1.md).

## Row contract

Add optional `row_class` to each normalized history message and to the matching
live transcript message. The field is independent of `parts=v1` and has exactly
these values:

| `row_class` | Meaning |
| --- | --- |
| `runtime_command` | A complete recognized provider runtime command, whoever submitted it. |
| `shell_command` | One recognized Claude, Codex or managed agy shell-escape (`!cmd`) row: the command or its output. |
| `compaction` | One provider-recorded context replacement, with its summary in `text`. |
| `notice` | A producer-attested notice (native ledger, launch, terminal or post-clear receipt), an existing daemon notice event, or a recognized Codex provider context frame. |

An unrecognized row omits `row_class` entirely: no null, empty string,
`unknown`, `user`, or inferred class. Ordinary human and assistant messages
have no class. An unknown slash command stays an ordinary prompt. Classifying
text is display data, never proof of authorship, consent, authority or transport
admission. A person can paste any recognized form.

`role` retains its existing meaning. A runtime command or a shell-escape row
recorded as user input keeps `role: "user"`; a marked human input also keeps that
role. Receipt-bound
native notices and [mailbox read events](mailbox-read-events-v1.md) keep
`role: "notice"` and gain `row_class: "notice"`. Newly exposed provider
compaction events use `role: "notice"`, `row_class: "compaction"`. Unmarked
recognized inputs keep their provider role and exact logical `text` bytes.
The class, rather than `role` or text matching, drives system-row presentation.

The prompt submitted by `clear --initial-prompt-file` is machine input. Before
pasting it, clear writes a private receipt
`sessions/<id>/clear-cards/<provider_session_id>.json`
(`agent-session.clear-card.v1`: `clear_id`, `provider`, `provider_session_id`,
`bytes`, `sha256` of the prompt as sent). The sent prompt is the file text
with surrounding whitespace trimmed, because providers record it that way, so a
file ending in a newline matches its row. The receipt is kept only when the
prompt was confirmed sent; a failed paste removes it.

The first human user row of that provider conversation is the only candidate. A
provider context frame before it (a Codex environment or instruction block) and
a runtime command row (the Claude `/clear` row that opens the conversation) do
not count. When its logical text (a Claude paste wrapper removed) has the
receipt's length and SHA-256, it is projected as `role: "notice"`,
`row_class: "notice"` with the full text in `text`, `human_prompt: false` and
`parts: []`, in every direction and page.

Like other notices it is excluded from
human-prompt selection, previews and titles; the session card reports it as
`last_message`, never as `last_prompt`, and Claude's `last-prompt` and
queue echoes of it are not prompts.

No text matching is involved: identical text
without the receipt, a later typed copy (even right after the card), or a row
only the receipt's digest differs from stays an ordinary user row. A prompt above a projection's text
bound (64 Ki characters in history, 16 KiB on the session card) is truncated
there and not bound. Both providers are covered.

There is no new top-level `kind`, notice envelope field, route or cursor.
The existing notice codec still returns kind/source/id/body; `row_class` does
not replace it or the `mailbox` event object. With `parts=v1`, compaction and
plain machine-text rows have `parts: []`; their `text` is the sole body.
Existing typed tool/notice parts retain their own semantics; a part whose kind
is `notice` does not by itself classify its enclosing assistant message.

`content_item_kinds` is Codex provider metadata, not a row class or a public
field added by this contract. Preserve its provider admission rules:
`user.text`/`user.image` identify candidate user input; known injected context
and unknown internal kinds do not become human input. Existing metadata-filtered
rows stay filtered. Only older, otherwise visible Codex user frames lacking
that metadata use the complete context-block recognizers below. Never derive
a class merely from absent metadata, an unfamiliar kind, or a leading slash.

Every class is excluded from human outbox acknowledgement, human prompt
association, first/last-user previews, stuck/pending reconciliation, attention
signals and automatic title/semantic-memory input. Existing provider filters
for sidechains, tool output, unrelated system rows and invalid native notice
proof remain in force. This display addition neither changes runtime input nor
widens a send/command admission policy.

## Runtime command table

The native machine-notice role includes Codex rows joined through the bounded
producer attestation defined in [session notices](session-notices-v1.md#daemon-continuations-and-machine-history).
The original physical response row supplies identity and paging order. A
client id is a causality token, and receives no display authority without the
exact positive row proof. Human messages containing the same envelope retain
their provider role.

Each provider adapter owns one small exact-token table. These are display
recognizers, not aliases or executable command definitions. They recognize only
commands actually recorded by that provider; no row is synthesized from a send
receipt or a presumed provider action.

| Provider | Exact command tokens |
| --- | --- |
| Claude Code | `/compact`, `/exit`, `/quit`, `/effort`, `/model`, `/usage`, `/login`, `/clear`, `/new` |
| Codex CLI | `/compact`, `/exit`, `/quit`, `/effort`, `/model`, `/usage`, `/login`, `/clear`, `/new` |

Match the complete logical input starting at column zero: the exact token,
optionally followed by ASCII space or tab and arguments. A newline, quote,
code fence or preceding prose is not a command separator. The logical input
must be one line. Token matching is case-sensitive: `/compactness`, `/Compact`
and `/custom` have no class. Preserve argument bytes, spaces and tabs. Claude
command-markup rows first use the existing fully matched command markup
projection; classification applies to that projected command text.

Preserve [#3014](https://github.com/sympoies/nils-cli/issues/3014): Claude's
literal `/compact` input and its command-markup echo are one command invocation;
retain the echo once, including arguments, rather than resurrecting the literal.
Two genuine invocations with identical text remain two commands. The command
row is distinct from the single compaction event below: requesting compaction
and completing a context replacement are different facts. Do not manufacture a
compaction event for an unsuccessful command.

Multiple compact command-markup echoes following one nonautomatic boundary and
summary belong to that same invocation until the next non-echo logical record
or boundary. Use the first echo for the command content and suppress later
echoes. A separate compaction or a command not attached to that pair remains a
separate invocation, even when its command text is identical.

## Claude shell-escape rows

A user types `!cmd` into the Claude Code prompt to run a shell command without a
model turn. Claude Code records it as two user rows. This class gives each row a
display classification so a consumer never parses the harness tags. Like every
class it is display data only: it never authorizes runtime input, and a person
can paste any recognized form.

Only a Claude `type: "user"` record of the bound session (not a sidechain or
meta record) is considered. Its complete logical text must match exactly one of
two forms. `<tag>` names below are literal, case-sensitive and unspaced.

| Form | Exact recognition rule |
| --- | --- |
| Input | The whole text is `<bash-input>` + CMD + `</bash-input>`. CMD is nonempty and contains neither `<bash-input>` nor `</bash-input>`. |
| Output | The whole text is `<bash-stdout>` + OUT + `</bash-stdout><bash-stderr>` + ERR + `</bash-stderr>`. The separator `</bash-stdout><bash-stderr>` occurs exactly once. OUT does not contain `</bash-stdout>`; ERR does not contain `</bash-stderr>`. OUT and ERR may be empty. |

CMD, OUT and ERR keep their bytes exactly: newlines, leading and trailing
whitespace are not trimmed and nothing is unescaped. Claude Code 2.1.330 writes
both forms exactly so: a plain string, no trailing newline, no `isMeta`, and
the two output tags adjacent with stdout first and both always present.

Anything else keeps the behavior it had before this class existed, with no
`row_class` and no `shell_command` field: surrounding prose, a different tag
order, whitespace between the two output tags, a missing half, nested or
repeated tags, an empty command, an unclosed tag, an output body that breaks
the rules above, and the same text in a Codex or agy transcript. That behavior
has two outcomes, which the fixture records as `outcome` on each malformed case:

| `outcome` | When | Behavior |
| --- | --- | --- |
| `excluded` | Claude text whose first non-whitespace characters are `<bash-` | Machine markup: no history row, no prompt event, as [Serve history v1](serve-history-v1.md) states. |
| `plain_row` | Any other text, including `run <bash-input>ls</bash-input>` and every Codex or agy row | An ordinary user row and human prompt. |

This contract does not change either outcome.

## Codex shell-escape rows

In the bound Codex transcript, an `event_msg` with `source: "user_shell"` on
the completed execution produces one input row followed by one output row.
For `exec_command_end` the execution is the payload. For `item_completed`
it is the `CommandExecution` item. The last argument of the shell invocation
contains the typed script. Preserve separate stdout and stderr when recorded.
When both streams are empty or absent, use `aggregated_output` as stdout.
Suppress the adjacent Codex `<user_shell_command>` context message for the
same command when it lacks content item metadata. Keep typed user messages.
A start event, a model execution or an absent source adds no shell rows.

Both rows share the event timestamp and physical offset. Append `.0` and `.1`
to the event id in input and output order. Forward and reverse pages keep
the pair together, so a page can exceed its requested limit by one row.

## Managed agy shell-escape rows

Only the managed session's private shell events produce these rows. A command
appears at admission, including while queued. Its output appears separately
after execution. The two rows can fall on different pages. Each id identifies
the conversation, launch, request, phase and transcript boundary. Neither
row supplies a human prompt, title, preview or prompt delivery proof. Text
in the agy transcript cannot create a shell event.

## Shell command fields

A recognized row carries a `shell_command` object and no other row does. The
two shapes are closed: no other keys are allowed.

| `phase` | Object | Row `text` |
| --- | --- | --- |
| `input` | `{"phase": "input", "command": CMD}` | CMD (bounded) |
| `output` | `{"phase": "output", "stdout": OUT, "stderr": ERR, "truncated": bool}` | `""` |

The `text` of an output row is empty so the output is sent once, in the object.
A consumer tells the input row from the output row by `shell_command.phase`.
`text` never contains the raw `<bash-*>` markup. The row keeps `role: "user"`,
has no `compaction`, carries no images, and has `parts: []` with `parts=v1`.
For Claude the row id is the usual history id and physical offset; the input row and the
output row are two separate rows with their own ids.

`command`, `stdout` and `stderr` are each cut to the first 65,536 Unicode scalar
values, without trimming. `truncated` is `true` only when `stdout` or `stderr`
lost characters; exactly 65,536 scalars is `false`. `command` is bounded without
a flag, and the input row `text` equals the bounded `command`.

For Claude, forward, latest/older, live transcript and card-preview projections
use the same recognizer. Normalized ids, class, text and `shell_command` agree. Neither row
is a human prompt: neither becomes a prompt event, a submitted-prompt record, a
`last_prompt`, a first/last-user preview, or title input. The card preview
reports the newest such row as `last_message` with this class and the same
`shell_command` object, as for `runtime_command`; an output row is eligible
although its `text` is empty, because the object is its body.

[Keyed Claude shell receipts](serve-prompt-v1.md) use the same input recognizer
on the complete transcript text before display truncation. A new input can
prove delivery only within the matching claim's conversation, incarnation
and dispatch window. Claude Code 2.1.354 can omit the whitespace after `!`
when it starts a queued command. Receipt matching allows that omission only
when no leading whitespace remains and the input has one possible owner.
History preserves the command as recorded. Output and queue bookkeeping
cannot prove shell delivery.

Known limit: while a session is busy, Claude Code records the typed `!cmd` as a
`queue-operation` enqueue whose `content` is `cmd`, with no shell marker and no
`queued_command` attachment. When the running turn ends, it writes the
`<bash-input>` and output rows, which are `shell_command` rows. History never
shows queue bookkeeping, so only the enqueue is unclassified and is not a row.
No rule ties it to the later input row, because equal text does not prove it was
a shell command. The enqueue still counts as a human prompt for ordinary
prompt matching, last-prompt recovery and the card `last_prompt`, until the next human
prompt. This class does not fix that. The queue caveat applies only to Claude.

## Compaction summary and paging

Expose exactly one `row_class: "compaction"` row per provider compaction.
For Claude Code, the primary transcript's `system/compact_boundary` is the
event anchor; its associated `isCompactSummary` user record supplies `text`.
The boundary and summary do not become two events. For Codex CLI, the top-level
`compacted` record is the anchor and `payload.message`, when it is a string,
supplies `text`. Missing summaries yield the empty string, not invented prose.
An unrelated continuation notice has class `notice`, not `compaction`.

The compaction row uses the existing history-id/physical-offset row-id format,
anchored at the boundary or `compacted` record, except for a paired Claude
command and compaction as described below. Use that record's timestamp when
available. It adds `compaction: {"summary_truncated": false}`. Retain the first
65,536 Unicode scalar values of the provider summary without trimming; set
`summary_truncated: true` only when more summary text exists. This is the
existing 64-Ki-character history text bound, distinct from the notice summary
input bound. There is no duplicate summary field, new original-body route, or
summary-derived cursor. `compaction` is absent on every other class.

Forward, latest/older, live transcript and card-preview projections use the same
classifier. Normalized ids, classes, text and compaction metadata must agree.
A summary on another raw line does not consume a second visible row. A Claude
boundary/summary followed by its adjacent compact command echo projects the
command first, then the compaction. The command uses the boundary offset for its
id and the echo timestamp; the compaction uses the echo offset for its id and the
boundary timestamp. Paging uses those same positions, so pages of size one retain
both rows once. Claude Code 2.1.317 local-command metadata caveats between the
summary and echo do not end the association. Literal
duplicate suppression remains unchanged; other rows keep file order. Card
previews retain the compaction when that adjacent echo arrives.

The cursor grammar remains a decimal byte offset. A traversal spanning the
ordering upgrade can repeat or miss a command/compaction at one pair boundary
when an old reverse cursor points to the echo. That offset remains valid; it
now excludes the compaction at the echo position and includes the command at
the earlier boundary position. Restart the traversal for an exact result.

The Claude summary must be the next complete logical provider record
after its boundary; intervening bookkeeping records may be skipped, but another
message or compaction boundary ends the association. When it crosses a page
boundary, resolve it through bounded adjacent provider context, never the
requested page alone; use at most the existing 16-MiB reverse window. An association
that cannot be resolved within that bound yields an empty summary consistently
in every direction.

An unfinished tail boundary is withheld until its summary
or following non-summary record is complete, so later pages do not return a
second version of the same event. A Claude boundary alone at EOF remains pending;
a complete Codex `compacted` record can be returned immediately even without
a summary. No full-transcript scan is required.

For Claude Code transcript boundaries with `compactMetadata.trigger: "manual"`,
publication waits further for a complete command echo or a following complete
logical record. Forward polling keeps its cursor at the pending boundary,
including while the echo lacks its final newline; when it completes, the command
precedes the compaction exactly once. A following non-echo message releases an
unpaired compaction. Card previews wait for the same manual association.

Automatic, missing and unknown triggers keep immediate summary publication at
idle EOF. Missing/unknown trigger metadata cannot promise causal order across a
late echo append. A live poller can receive the compaction before the echo, then
receive that same compaction id again when the echo arrives, without receiving
the command in that ongoing cursor traversal. Restart after the pair completes
to read the command followed by its compaction. Claude Code 2.1.296 boundaries
include the trigger metadata.

The transcript trigger shape was checked in Claude Code 2.1.296; the official
[SDK boundary reference](https://code.claude.com/docs/en/agent-sdk/typescript#sdkcompactboundarymessage)
also defines manual/auto triggers, under the stream adapter's separate
`compact_metadata` field.

## Notice recognition

The sole kind-to-label table is in
[Session notices v1](session-notices-v1.md#shared-kind-to-label-table).
The summary renderer uses that table; unmarked titles do not classify history rows.
There must not be a separate consumer title list or private producer registry
in the daemon. Recognize only logical input or an already-admitted daemon
notice, after exact provider-wrapper handling, before human preview selection.

Order of classification: admitted compaction metadata, recognized runtime
command, recognized Claude or Codex shell-escape row, producer-attested notice
or existing daemon notice event, then the Codex provider context frames below.
This also applies to mailbox alerts and wakes. A bare `<!-- agent-notice:v1 ... -->` header without producer evidence does not
classify a user row as `notice` (unless a receipt lookup could not finish, in
which case the row conservatively keeps `row_class: "notice"` with
`author: "unknown"` and is not cached). Invalid or unsupported notice envelopes
do not enter text recognition. Never search a later line or a quoted region for
a marker. Recognizing text does not admit excluded provider rows.

| Form | Exact recognition rule | Kind used for table lookup |
| --- | --- | --- |
| Codex instruction frame without kinds | Entire input is `# AGENTS.md instructions for <title>` + LF LF + `<INSTRUCTIONS>` + LF + nonempty content + LF + `</INSTRUCTIONS>`, optionally final LF; `<title>` is a nonempty single line. | No envelope kind is invented |
| Codex environment frame without kinds | Entire input is `<environment_context>` + LF + nonempty content + LF + `</environment_context>`, optionally final LF. | No envelope kind is invented |

The context-frame rules apply only to Codex user frames lacking
`content_item_kinds`. They require complete, balanced outer delimiters with no
extra leading/trailing prose or nested outer block. Bodies remain literal text;
classification executes nothing. Other providers and partial wrappers have no
class from these rules.

The earlier bootstrap form containing a private producer sentinel is a known
gap: this public contract neither publishes nor recognizes it. It remains an
ordinary unclassified prompt. A valid `dispatch.bootstrap` envelope is
recognized; an unmarked `※ Dispatch start：` input is retired like every other
stored-title form. There is no configurable
private-form hook. This is an explicit scope decision for #3226, not permission
to guess at bootstrap-like prose.

The legacy plain-text forms are retired: `※ <title>：` stored-title rows,
fixed and dated `Mailbox:` lines, compact letter counts, total unread counts,
explained category counts, the earlier coordination unread sentence (with or
without its queue date), and the earlier compaction continuation sentence.
They have no `row_class` and render as ordinary provider rows, including when
already stored. History rows retain their logical text bytes; ordinary prompt
preview normalization applies. Consumers must
repin the fixture when adopting this change and never repeat text matching.

The Codex instruction and environment frames remain recognized as provider
context, independently of notice formats. Envelopes, admitted daemon notice
events, runtime commands and provider compaction metadata retain their rules.

Mailbox producers emit current notice envelopes through supported routes. Two
wake routes submit body-free plain text instead:

- Claude terminal: when the writer gate is off, the provider version is
  unsupported, no receiver is attached, the native runtime is unavailable or a
  replacement tmux session has no startup hook evidence yet, the controller may
  paste one line that starts with `Unread mailbox messages; run` and carries the
  exact inbox command. The
  [mailbox contract](coordination-mailbox-v1.md) owns when it is sent.
- Managed agy: the ACP prompt starts with the same line and adds the read steps.

Neither form has a `row_class`. Both render as ordinary provider rows; do not
match their text.

Hook delivery has no plain-text form. With the writer gate off, a hook sends
nothing and does not claim the queued generation. Unread mail always remains
available to explicit inbox reads.

## Fixture pin and implementation acceptance

The JSON fixture contains a Draft 2020-12 schema for the class projection plus
language-neutral positive/negative rows, command tokens, compaction grouping,
summary encoding and paging expectations. The schema describes only these
additions to existing message objects; it is not a replacement history schema.
Fixture cases are design expectations, not claims of passing runtime tests.

After this design merges, consumers pin the fixture by the immutable merged
commit and path, and record that SHA in their own contract test. Target:
2026-11-09 for sympoies/salon#266, #267 and #268. Do not pin a moving branch.
No implementation slice starts before the design merges.

Implementation acceptance must exercise synthetic Claude and Codex transcripts
through the authenticated HTTP history boundary: every shell-escape input and
output case in the fixture `shell_commands` list, including stderr-only and empty
output, malformed lookalikes, the `shell_command_bound` limits, and no human
prompt event or `last_prompt` from either row; every command with/without
arguments, identical repeated invocations, one event per compaction, summaries
on page boundaries, scalar truncation, notice positives and lookalikes,
metadata admission, plain-text byte preservation, and identical forward/reverse,
live and preview classification. Send-path tests compare runtime input bytes
before/after the display change. The notice slice covers every label-table row,
unknown kinds, 70/71 scalars, invalid single-line input and exact mailbox wake
bytes. Rendered UI acceptance is scheduled separately by the coordinator.
