# Conversation archive v1

Design contract for [#4730](https://github.com/sympoies/nils-cli/issues/4730).
The writer, [send origin capture](https://github.com/sympoies/nils-cli/issues/4731),
[transcript import and reconciliation](https://github.com/sympoies/nils-cli/issues/4732)
and downstream readers share this schema.
[Fixtures](fixtures/conversation-archive-v1/) accompany it.

The archive is a durable, append-only record of what the user said and what the
agent finally answered, per turn, for every managed agent session. It is not a
transcript: it never stores thinking, tool calls or intermediate output.

## Record

One JSON object per line, UTF-8, `\n` terminated. Unknown fields must be
ignored by readers. Required fields on every row:

| Field | Type | Meaning |
| --- | --- | --- |
| `v` | integer | Schema version, `1`. |
| `id` | string | Dedup key, 64 lowercase hex characters ([Dedup key](#dedup-key)). |
| `ts` | string | Event time, UTC RFC 3339 with exactly three fractional digits and a `Z` suffix, for example `2026-12-14T03:04:05.678Z`. Live capture uses the hook receipt time; a reconciler uses the transcript row's own timestamp. Any other form is invalid. |
| `turn_id` | string | Provider turn id: Codex `turn_id`, Claude `prompt_id`, or `text:<text key>` when the provider gives none. For `peer` and `notice` rows, the id of the turn that was running or most recent when the row was written. |
| `role` | string | The session record's `role`, which must be [on the list](#roles). `_unassigned` stands for a session without one, and such a row is not stored. |
| `session_id` | string | The agent-session session id. |
| `provider_session_id` | string or null | The provider's own session or thread id when known. |
| `provider_msg_id` | string or null | The provider's own message id when known. Live capture usually has none; a reconciler may fill it. It is not part of the dedup key. |
| `host` | string | Short hostname of the writing host. |
| `harness` | string | `claude`, `codex` or `agy`. Required on every row (agent rows must carry it; user rows carry it so the key is derivable). |
| `speaker` | string | `user` or `agent`. |
| `who` | string or null | User rows: the caller-supplied sender label or the sender session id for peer mail; `null` when unattributed. Agent rows: `null`. |
| `cls` | string | `human`, `peer`, `notice` or `final`. |
| `source` | object | `{ "kind": <string>, "msg_id": <string or null> }`. `kind` is `terminal`, `send`, `console`, `telegram`, `mailbox` or `notice`. `msg_id` is the Telegram, mailbox or notice message id when available. It is required (not null) for `peer` and `notice` rows, whose dedup key is built from it. |
| `text` | string | The user text, or the agent's final answer for the turn, after redaction. |
| `capture` | string | `hook`, `reconcile` or `import`. |
| `redactions` | integer | Number of redactions applied to `text`, `0` or more. |

Agent rows (`speaker: "agent"`) also carry `model`, `effort`, `account` and
`stop_reason`. `stop_reason` uses the ACP values (`end_turn`, `max_tokens`,
`refusal`, `cancelled`, and so on). A value that is unknown is `null`, never
guessed. `effort` is the lowercase level string whether the payload gives a
string or an object with `level`.

Optional fields:

- `images`: a list of `{ "sha256": <64 hex>, "mime": <string>, "bytes": <integer> }`.
  Images are stored by reference only. A row with inline image data (any
  `data` key, a `data:` URI, or base64 content) is invalid.
- `truncated`: `true` when `text` was cut at the 1 MiB per-row cap. The cut
  falls on a UTF-8 character boundary at or below 1,048,576 bytes.
- `incomplete`: `true` on a `final` row whose turn never got an answer. The
  turn was interrupted after commentary or during a tool call, or the session
  stopped while it ran. `text` is the last text the agent wrote in it, even if
  that was commentary. The field is absent on every other row, including an
  empty `final` row of an interrupted turn. A turn whose session stopped before
  the agent wrote any text, with no interrupt record, has no `final` row. Only
  import and reconcile write this field.
- `batch`: the id of the import or reconcile run that added the row from a
  transcript. Rows of live capture, also those that waited in the spool, and
  rows from before this field have none. It is not part of the dedup key.

### Classes

| `cls` | `speaker` | Meaning |
| --- | --- | --- |
| `human` | `user` | A prompt typed or sent by a person. |
| `final` | `agent` | The agent's final answer for the turn, or the empty answer of an interrupted turn. |
| `peer` | `user` or `agent` | A mailbox body read by the session (`user`, `who` = sender session id) or sent by it (`agent`). |
| `notice` | `user` | An agent-session notice injected into the session. |

### Never stored

Thinking or reasoning, tool calls, tool results, intermediate or commentary
output (except the last text of an `incomplete` turn), and inline image data.
`text` for a `final` row is exactly the
provider's final-answer string and nothing from the surrounding transcript.

### OpenTelemetry GenAI equivalents

Where names overlap, a mapper can use these attributes: `session_id` →
`gen_ai.conversation.id`, `harness` → `gen_ai.provider.name`, `model` →
`gen_ai.response.model`, `stop_reason` → `gen_ai.response.finish_reasons`.
`turn_id`, `who` and `source` stay local.

## Dedup key

`id` is the lowercase hex SHA-256 of the UTF-8 bytes of

```text
<harness>|<provider_session_id>|<turn component>|<cls>
```

joined by the single character `|`. The inputs contain no `|` (ids are opaque
provider tokens; a value containing `|` makes the row invalid). Capture that
has no provider session id uses the agent-session `session_id` in its place, for
every row of that session.

Live capture and a later transcript reconciler must derive the same key for the
same record, so every input uses only values present in both the live payload
and the provider transcript. The provider message id is never an input.

### Turn component

| Class | Turn component |
| --- | --- |
| `final` | the turn id |
| `human` | `<turn id>#<text key>` |
| `peer`, `notice` | `source.msg_id` |

- **Turn id:** Claude `prompt_id`; Codex `turn_id` (notify `turn-id`).
  When the provider gives none, the turn id is `text:<text key>`, in the key
  and in the row's `turn_id` field. A reconciler cannot match such a row; it may
  coexist with a reconciled duplicate. This is the only fallback.
- **Text key:** the first 16 hex characters of the SHA-256 of the row's raw
  text, trimmed of leading and trailing characters with the Unicode
  `White_Space` property (Rust `str::trim`), before redaction and truncation. It makes the key stable across redactor versions.
- **Why `human` carries a text key:** one turn can hold several human rows (a
  queued prompt, or an extra Codex `user_message`). Keying them by content gives
  every row a distinct id, needs no counter shared between the live writer and
  the transcript reader, and makes a replay of the same payload collapse. Two
  human rows in one turn with identical trimmed text are one record, accepted.

### Per harness

| Harness | `provider_session_id` live | `provider_session_id` in the transcript | Turn id live | Turn id in the transcript |
| --- | --- | --- | --- | --- |
| `claude` | hook `session_id` | the row's own `sessionId` | `UserPromptSubmit`, `Stop`, `Interrupt` carry `prompt_id` | `promptId` on the turn's human user row |
| `codex` | hook `session_id`, or notify `thread-id` | the thread of the rollout, which its first `session_meta` states | hook `turn_id`; notify `turn-id` | `turn_id` of the turn's `task_started` and `turn_context` events |
| `agy` | — | the conversation id, which names the directory that holds the log | — | the decimal `step_index` of the turn's `USER_INPUT` step |

Import and reconcile read agy turns exclusively from the transcript. Two equal
prompts at different step indices remain distinct. Reconcile can run before a
session transition or on a schedule, long after delivery evidence expires.
An agy human row always has `source.kind: "terminal"`, `source.msg_id: null`
and `who: null`. No transcript reader infers a sender from matching text.

### Codex rollout files

Import and reconcile read `rollout-*.jsonl` and `rollout-*.jsonl.zst` in
`sessions/` and `archived_sessions/` without changing the provider files.
[Codex 0.177.3](https://github.com/openai/codex/blob/rust-v0.177.3/codex-rs/rollout/src/compression.rs)
and [0.180.0](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/rollout/src/compression.rs)
compress the same JSONL bytes with Zstandard. When both files exist, the reader
uses the plain file. Compression does not change the thread, the owner or the
row keys. The same role, copied turn, dry run and batch rules apply.

The reader decodes one line at a time and accepts at most 256 MiB of output per
compressed file. It keeps no rows from a failed file and continues with the
others. The result reports the number of such files in `compressed_rollouts`
and the counts by reason in `compressed_rollout_errors`. They are `truncated`
for unexpected end of input, `corrupt` for other decoding or JSON errors and
`oversized` for output over the limit. A successful read adds nothing to these
counts. A reconcile run with `--changed` retries failed files.

### Human rows in the transcript

A Claude transcript row is a human row when it is a `user` row with string or
text-block content, or an `attachment` row of type `queued_command` (its
`prompt` is the text), and none of these exclusions apply:

- `isMeta` is true, `isCompactSummary` is true, or `isSidechain` is true;
- the content is only `tool_result` blocks;
- the text is a command or caveat wrapper (`<command-name>`,
  `<local-command-caveat>`, `<local-command-stdout>` and similar), which is a
  notice;
- the row, or its attachment, states an `origin.kind` other than `human`, a
  `commandMode` other than `prompt` or a `promptSource` of `system`, or the
  text starts with other machine markup (`<task-notification` and similar);
- the text starts with `[Request interrupted by user`, even for a first
  prompt, a new `promptId` or an explicit human source.

Only the exact text `[Request interrupted by user]` or
`[Request interrupted by user for tool use]` can cancel the active turn.
The row must have no human `origin` or human `promptSource`. Its `promptId`
must be absent or equal to the active turn's ID. A new ID cannot cancel a
turn with a different or missing ID. Repeating the interrupt adds no row.

An excluded row that states another `promptId` still starts a turn, so its
answer is keyed to that turn. A prompt that is an agent-session notice is a
`notice` row, as in live capture.

A human row takes the `promptId` of its own row, or, for a `queued_command`
attachment, of the turn that runs, also when an excluded row started it. Each
Codex notify `input-messages` element is its own human row.

A Codex prompt is a human row for the turn whose `task_started` precedes it. A
legacy rollout has it as a `user_message` event. A paginated rollout has an
`item_completed` event with a `UserMessage` item, and the text is that of its
`text` parts, joined without a separator as in the prompt of the hook. The final
answer is the `agent_message` or the `AgentMessage` item with the phase
`final_answer`, or else the `last_agent_message` of `task_complete`.

The `final` row of a turn is the last assistant `text` block that follows the
turn's last human row and precedes the next turn's, never thinking or tool use.
Text that a tool call follows is not an answer. When a Claude transcript carries
an interrupt marker row or a Codex rollout carries a `turn_aborted` event for
the active turn, the turn ends with `stop_reason: "cancelled"`. If the agent
had not written any text yet, import and reconcile restore an empty `final` row
(`text: ""`, `stop_reason: "cancelled"`, without `incomplete`), keyed by the
turn id and timestamped from the interrupt record, matching live capture. For
the last turn of a transcript that has not ended with an answer or interrupt,
the state of the session decides:

| Session | Last turn |
| --- | --- |
| runs and works on a turn | no `final` row, because more text can follow |
| runs and is idle, or its state is unknown | a `final` row only for an answer |
| no longer runs this conversation | an answer, or an `incomplete` row |

A turn before the last one that has no answer gets an `incomplete` row.

An agy human row is a `USER_INPUT` step with source `USER_EXPLICIT` and status
`DONE`. Its text is the content of the `<USER_REQUEST>` block. The `final` row
is the last `PLANNER_RESPONSE` step with source `MODEL`, status `DONE` and text
before the next human step. The step log shape is pinned to agy 1.6.0.

### Copied rows after a resume or fork

A transcript that continues or forks another may contain copied earlier rows.
New turns after the resume use the new session id live, and the transcript
agrees.

- **Claude:** a copied row keeps its original key, from its own `sessionId` and
  never from the id of the file. It gets the role and id of the known session
  that owns that conversation. If the row states no `sessionId`, or no known
  session owns it, the row is skipped and counted, not guessed.
- **Claude forks:** a fork copies the turns of its parent to the start of its
  file and gives them its own `sessionId`. Not every version marks the copies. So
  a turn is stored only when a row proves that it belongs to this file. All other
  prompts and slash commands are skipped and counted.

  The rows are first put in the order of `parentUuid`, because Claude can write
  an own row between the copied ones. A row belongs to this file when one of
  these is true:
  - its `session_id` is its `sessionId`, or its `turnPromptId` is its `promptId`.
    A copy keeps the values of its origin.
  - it is a `user` row and its `promptId` is not that of the first `user` row. A
    fork gives all copied rows the `promptId` of its first own turn, or none.
  - it stands between an input and an answer that proves itself, or it is that
    input.
  - it follows a row that belongs to this file.

  Both directions of proof require the same nonempty `sessionId` on every
  row of the parent chain. This includes the preceding row when `parentUuid`
  is unstated. A missing or different ID stops the chain. An answer that
  cannot reach its input proves none of the intervening rows. These rules
  apply equally to ordinary prompts and literal interrupt markers.

  An answer without proof is never stored, but it can show that a turn went on.
  This is so when its parent chain reaches a row of the active turn that belongs
  to this file, and the `sessionId` is missing or changes on the way. Its text
  then replaces the answer before it, so the turn has no answer until a later row
  proves one, and the text is counted. If it only calls a tool, the answer before
  it is `incomplete`. Any other answer without proof changes nothing.

  A skipped `user` row ends the active turn, unless it states the `promptId` of
  that turn. A row that states no `promptId` and is not a prompt or command, such
  as a tool result, does not end it when its parent chain reaches the turn in the
  same way.

  A row is a copy when it, or a row after it, has one of these marks. This rule
  comes before the ones above:
  - `forkedFrom` (`/branch`, and `fork_session` of the public Agent SDK 0.2.204),
  - a `requestSessionId` that is not its `sessionId`, or a `turnPromptId` that is
    not its `promptId` (`claude --fork-session`),
  - a version before 2.1.250. Nothing in such a file shows a copy, so no row of
    these versions is stored. Turns that a later version added are stored.

  Pinned to forks of synthetic sessions. A terminal session writes `session_id`
  since 2.1.250. `turnPromptId` exists since 2.1.334 and `requestSessionId` since
  2.1.330, but a fork by 2.1.334 or later does not add them to rows of an older
  version. A fork by 2.1.250 writes its own `version` into the copied rows, later
  ones keep the original.

  This also holds back some own turns, because their rows look like copies. They
  are counted in `before_first_own_row`:
  - the first turn of a `claude -p` run of 2.1.250 to 2.1.333, because it writes
    no `session_id`,
  - a first prompt of these versions that was interrupted before any answer.

  A row whose `uuid` is in the transcripts of two conversations, with nothing
  that shows which one is the copy, is skipped and counted for both. Rows from
  before 2.1.250 count here too, although none of them is stored.
- **Same text in two roles:** a prompt or final answer is held back and counted
  when a conversation of another role has the same trimmed text. This applies to
  every harness.
  - With the same `ts`, the other conversation can be of any role or of no known
    session, and its row can be from before Claude Code 2.1.250. There is no
    option to store such a row.
  - With another `ts`, both roles must be archived. `archive import
    --include-repeated-text` stores these rows.

  Reconcile remembers a fingerprint of each such text in its state directory,
  because a run can read only one of the two conversations.
- **Codex:** copied turns are skipped and counted. Codex gives the copied lines
  the time of the fork, so their line times are wrong. The copy starts at a
  first `session_meta` with `forked_from_id` and no `history_base`, or at a
  `session_meta` of another thread. With `history_base` the fork refers to the
  history and holds no copy. The copy ends at a `thread_settings_applied` event
  with the `thread_id` of the fork. In a rollout without that event, all turns
  from the start of the copy are skipped and counted. This is pinned to the
  source of Codex 0.177.3.

### Fixture findings

- Claude's `prompt_id` is in the transcript on user rows as `promptId`.
  Assistant rows do not carry it.
- Codex's `turn_id` is the same in the hook, in notify and in the rollout, so
  the Stop hook and notify for one turn collapse to one `final` record. The
  rollout shape in the fixture is synthetic; #4732 must confirm it for each
  pinned Codex version and report a version where `turn_id` is absent.
- The `queued_command` attachment shape is synthetic as well; #4732 confirms it.
- An interrupted turn writes a `final` row keyed like any other `final` row of
  that turn. A later Stop with text supersedes it (below).

[expected-keys.json](fixtures/conversation-archive-v1/expected-keys.json) lists
the inputs and resulting ids with the fixtures that yield each, including a
turn with two distinct human ids.

### Choosing one record

Readers treat rows with the same `id` as one record:

- For `human`, a recorded delivery source wins over `terminal`, even if a
  transcript row has an earlier timestamp or is in another month. Among rows
  with the same attribution priority, and for `peer` and `notice`, choose the
  earliest `ts`, then lexicographically smaller `host`, then file order.
- `final`: only rows with non-empty `text` compete. A row without `incomplete`
  wins over one with it, then the latest `ts` wins (same tie-breaks). If every
  row is empty, the earliest wins. This keeps the
  real answer after a blocking Stop hook produces a second Stop with the same
  `prompt_id`, or after an empty interrupt row.

For the same human `id` the writer appends a delivery-attributed row once
if the month holds only a terminal row. A later import or reconcile cannot
replace that attribution. The spool keeps the same preference. Other repeated
non-final ids are skipped. A `final` row with different text is
appended so it can supersede. An `incomplete` row is skipped when the month has
an answer for its `id`, and an answer is appended even if an `incomplete` row
has the same text. A reconciler follows the same rule.

When live capture and the transcript have different answers for one turn, both
rows are kept once. The live row normally wins, because its `ts` is the time
when the hook ran, which is after the transcript row was written. Because a
row's month comes from `ts`, readers also collapse equal ids across files, so
a copy that landed in an adjacent month never counts twice.

## Layout

```text
<archive dir>/<role>/<YYYY-MM>.<host>.jsonl
<archive dir>/<role>/<YYYY-MM>.<host>.jsonl.zst
<archive dir>/<role>/<YYYY-MM>.<host>.lock
```

The `.lock` file is the per-month exclusive lock (see [Appending](#appending)).
It holds no rows and readers ignore it.

A month is one of the two row files: `.jsonl` while it is open and `.jsonl.zst`
after its [close](#monthly-close). A copy to another host takes only these two
kinds. It leaves out `.lock` files, hidden temporary files (`.tmp*`), which a
close or a late row creates in the role directory, and the
[spool](#fail-open), whose rows reach a month file later.

- The month comes from the row's UTC `ts`.
- Directories are mode `0700` and files are mode `0600`.
- `role` is used as one path component: any value containing a path separator,
  `.` or `..`, or an empty value is replaced by `_unassigned`.
- The archive dir is configurable and defaults to
  `$XDG_DATA_HOME/agent-session/conversations`, normally
  `~/.local/share/agent-session/conversations`.
- Each host writes only its own files, so a central host can collect them with
  append-only sync and never merges.

### Appending

A writer opens the file with `O_APPEND`, takes `flock(LOCK_EX)` with a bounded
wait, and writes each row with one `write()`. A writer that cannot get the lock
in time spools the row; it never drops it and never skips silently. If the last
byte of the file is not `\n` when the writer opens it, the writer truncates the
partial last line first.

Appending, partial-line repair, monthly close and late-frame appends all take
the same exclusive lock, a lock file `<role>/<YYYY-MM>.<host>.lock`, so a close
never races a late writer.

### Fail open

A failed write never fails or blocks the turn or the hook. The 250 ms
`agent-hook` deadline includes starting the archive helper. Expiry is silent.
If the helper stops before it spools a row, there is no receipt to replay.
Reconciliation can recover a missed prompt or answer only from a retained
transcript eligible for import.

The writer spools each row as one file `<id>.json` (mode `0600`) in a directory
beside the archive, `<archive dir>.spool/`. The next writer call or the
reconciler drains the spool by appending each row and deleting its spool file.
The `id` makes a retry idempotent. The next writer call has little time and
can leave rows of a large month in the spool. A reconcile run has no such limit.

### Readers

A reader skips a final line that does not parse as JSON. Any other unparsable
line is a corrupt row: it is skipped and reported, and does not stop the read.

Files change while they are read, and a reader takes no lock:

- An open month grows, and its rows are not in `ts` order, because an import
  adds older turns later. A partial last line can also be cut off before the
  next append. A copy that only adds bytes must therefore stop at the last
  `\n`.
- A closed month can gain frames. When the last frame is cut off, the rows
  before it are valid, and the next read finds the rest.
- During a close both files exist for a moment, and they stay if the close is
  killed there. A reader reads both, because equal ids collapse. When a listed
  `.jsonl` is gone, the reader opens the `.jsonl.zst` of the same month.

[sample-month.jsonl](fixtures/conversation-archive-v1/sample-month.jsonl) is a
made-up month from the real writer: all three harnesses, imported and
reconciled rows, an interrupted turn that was answered later (two rows with one
id) and an incomplete turn. After a format change, renew it with
`UPDATE_ARCHIVE_SAMPLE=1 cargo test -p nils-agent-memory --test sample_month`.

## Redaction

Before every write, the existing secret redaction runs on `text` and the number
of redactions is recorded in `redactions`. The raw value appears nowhere under
the archive or spool directories. One order applies everywhere: the text key
and the `text:<text key>` turn id are hashed from the raw trimmed text first
(see [Dedup key](#dedup-key)), so ids never depend on the redactor; redaction
then runs on the stored text, before truncation and before every write.

## Monthly close

A month that ended at least 7 days ago is compressed to
`<YYYY-MM>.<host>.jsonl.zst` with `zstd -19`. Before the original is removed,
the output passes `zstd -t` and its decompressed line count and SHA-256 equal
the original's. A row that arrives after a month is closed is appended as a new
zstd frame to the `.zst` file, so the file still decompresses as one stream and
`rg -z` can search it.

## Batches

Each import or reconcile run that writes has an id of its own, which is the
`batch` of every row that it adds. A run that was stopped before its end leaves
its id to the next run of the same command on the host, so one id covers both. A
run that ends with failures keeps its id for itself.

`agent-session archive remove-batch <id> --execute` removes every row of this
host whose `batch` is exactly that id, from open and closed months. Every other
line keeps its bytes. A month is replaced as a whole, under the lock of the
month. If a removal stops, each month is the old or the new file, and a repeat
removes the rest. A month without any row left stays as an empty file.

A removal has three effects that the person who runs it must handle:

1. **The central copy still has the rows.** The sync only appends, so replace the
   copy of each month that the command lists.
2. **Reconcile can add the rows again.** Keep `reconcile_minutes` at `0` and do not
   run `archive reconcile` until the cause is repaired.
3. **The removed row can be the only copy.** A provider can delete its transcripts,
   and then no later run can add the turn again. Check that they still exist
   before a removal.

A reconcile run with `--changed` skips transcripts that did not change, also when
their rows were removed. After the repair, run it once without that option.

## Removal

`agent-session archive remove --role <role>` removes the rows of sessions or of a
speaker under one role, and keeps them out. Without `--execute` it only counts.
It works on the months and the spool of the host that runs it.

| Selection | Removed rows | Kept out |
| --- | --- | --- |
| `--session <id>` | every row with this `session_id` | the same, also rows that are not stored yet, under every role |
| `--speaker <who>` | the user rows whose `who` is exactly this, and the `final` rows of the turns of its `human` rows | these rows, by their `id` |

The caller names the sessions. The command does not know which person used one.

**A speaker matches only rows that state one.** `who` is `null` for a prompt that
was typed in a terminal, came through the Console or was sent without
`--sender`, and for every prompt that import or reconcile added. The result
counts these prompts of the role, and does not guess their sender. A later
message of the speaker is stored again. To remove these too, select the
session. A label is not a proof of identity.

If two people wrote in one turn, the answer of the turn is removed with the
message of either, and the message of the other stays.

Only a valid row is matched. Every other line and spool file keeps its bytes.

### Marks

The marks are in `<archive dir>.removed` (mode `0700`, files `0600`). They hold no
message text.

- `<session id>.json` has the session id, the time and the conversations that the
  session ran. Import and reconcile name the first session that ran a
  conversation, which can be another one than live capture named. So they store no
  turn of these conversations, whoever owns them now.
- `rows/<id>` is an empty file for each row of a speaker, and for each answer that
  can still arrive.

All marks are written and synced before any row is removed, also those for the
conversations that only a row names. If the removal stops, no row can come back,
and a repeat with the same selection removes the rest. For a speaker, the answers
are removed before the messages, because only the message shows whose answer is
left. When the marks cannot be written, no month and no spooled row changes.

Every writer checks the marks two times:

- Live capture checks them before it saves a row in the spool. From the check
  until the row is saved it holds a shared `flock` on the archive directory. A
  removal takes the exclusive lock once after it has marked, and then reads the
  spool.
- Every writer checks them again under the lock of the month, before it creates
  the file of the month. A removal lists the months after it has marked. A month
  that has only a lock file counts, so the first row of a month is found too.

A writer that finds a mark for a row in the spool does not store the row and
leaves its spool file. This file can be all that leads a repeated removal to a
conversation or an answer. Only a removal under the role of the row deletes it,
and until then the text stays in the spool.

When a writer cannot read them, it stores nothing: a live row waits in the spool,
and an import or a reconcile run fails.

A mark stays until an operator deletes its file. After that, run reconcile once
without `--changed` to add the turns again. Move the marks together with the
archive directory.

A prompt whose provider gave no turn id has another `id` in the transcript. A
speaker mark cannot hold it back, so the result counts these prompts. A session
mark does.

### Copies

The result lists each copy of the rows as covered or not covered:

- **Covered:** the months and the spool of this host.
- **Not covered, with a count:** the rows that the same selection would remove
  under other roles, months that another host name wrote into this directory, and
  temporary files that a stopped writer left.
- **Not covered:** other hosts, the central copy, backups, provider transcripts,
  and the session records, prompts and mail in the state directory.

Run the command with the same arguments on every host that archives the role. A
conversation that moved to another host has another session id there. Replace the
listed months on the central host, because a sync that only appends keeps the
removed rows. An archived `peer` row of a removed session in the archive of its
recipient has the session id in `who`, so `--speaker <session id>` selects it.

## Roles

Only a session whose `role` is on the configured list is archived. A session
with another role or without one writes nothing, not even a spool row. The list
is empty by default, so nothing is archived until it is set:

```toml
[archive]
roles = ["role-a", "role-b"]
```

- The rule is the same for live capture, import and reconcile. The match is
  exact. `AGENT_SESSION_ARCHIVE_ROLES=role-a,role-b` replaces the list of the
  file. An empty variable counts as not set.
- Import and reconcile use the role that the session record or the history entry
  has now, for all turns of the session. A copied turn follows the session that
  ran it.
- Import and reconcile count the transcripts and prompts of sessions that have no
  role, by harness and month, because their missing role can be a mistake. They
  include the prompts of Claude Code versions of which no row is stored. A
  session with a role that is not on the list is not counted. The counts hold no
  conversation text.
- When a role leaves the list, its rows stay in the archive and new turns are
  not stored. Its rows in the spool wait there, as for a disabled source.
- When a role joins the list, reconcile also adds the earlier turns of its
  sessions.

## Switches

One switch per source. A disabled source writes nothing, not even a spool row.

| Switch | Source | Default |
| --- | --- | --- |
| `user` | `human` rows from user prompts | on |
| `final` | `final` rows from final answers and interrupts | on |
| `mail_in` | `peer` rows from mailbox bodies the session reads | off |
| `mail_out` | `peer` rows from mail the session sends | off |
| `notice` | `notice` rows | off |

Resolution order is environment variable, then config file, then default.

- Config file: `${XDG_CONFIG_HOME:-$HOME/.config}/agent-session/archive.toml`,
  an `[archive]` table with boolean keys named as in the table, the list
  [`roles`](#roles), an optional string `dir` and an optional integer
  `reconcile_minutes`.
- Environment: `AGENT_SESSION_ARCHIVE_<NAME>` with the upper-cased switch name
  (for example `AGENT_SESSION_ARCHIVE_MAIL_IN=1`), accepting `1`/`0` and
  `true`/`false`; `AGENT_SESSION_ARCHIVE_ROLES` for the roles, separated by
  commas; `AGENT_SESSION_ARCHIVE_DIR` for the directory; and
  `AGENT_SESSION_ARCHIVE_RECONCILE_MINUTES`.

`reconcile_minutes` is the time between two reconcile runs of
`agent-session serve`. The default is `0`, which turns them off.

A reconcile run, periodic or manual, has no date limit and stores the old turns
of every session on the list. It has no dry run. Its rows can be removed only
[afterwards](#batches). So do not set the interval, and do not run
`archive reconcile`, on a host before its import is approved and done.

A delete of a session on the list leaves a private note, also while the interval
is `0`: the role, the session id and the names of its conversations, but no
message text. Without it, a later import could not find the role. The first
reconcile run that stores everything removes the note. A note that is older than
30 days is removed in any case: by the next reconcile run, or, while the interval
is `0`, by `agent-session serve` at start and once a day. Turns that were not
stored by then have no role any more.

## Capture rules

- **Claude:** `UserPromptSubmit.prompt` writes a `human` row; `Stop.last_assistant_message`
  writes a `final` row; `Interrupt` writes a `final` row with
  `stop_reason: "cancelled"` whose `text` is the payload's
  `last_assistant_message` when present and the empty string otherwise.
  Nothing is made up. Model, effort and account come from the payload, else the
  session record. A prompt that starts with
  [machine markup](#human-rows-in-the-transcript) writes no `human` row, because
  Claude Code sends its task notifications through the same hook.
- **Codex:** the prompt (hook `prompt`, else each notify `input-messages`
  element) writes a `human` row; the final answer (Stop `last_assistant_message`,
  else notify `last-assistant-message`) writes a `final` row. Hook and notify
  for one turn share a key, so they are one record under
  [Choosing one record](#choosing-one-record): the writer skips the second
  `final` row when its text is identical. `Interrupt` behaves as for Claude.
- `human` and `final` rows with empty `text` are not written, except the
  interrupt `final` row.

### Send origin

For an admitted Claude or Codex prompt, match the exact delivered UTF-8
bytes before stripping a notice envelope, trimming, truncating or redacting.
The private `input-origin` store retains a SHA-256 digest and delivery metadata
for up to 300 seconds inclusive, capped at 128 entries per session. The oldest
unclaimed match must belong to the same session and runtime launch. Its
optional `source`, `who` and `msg_id` describe the delivery. The archive binds
`archive_id` under the session's origin lock so replay of the same hook or
notify reuses the claim. A different turn needs another delivery. Authenticated
`input classify` consumes its own independent observation.

| Delivery path | Archive source and labels |
| --- | --- |
| CLI `send` through `send_to_session` | `send`, with `who` from optional `--sender` |
| Console `/send` through `send_to_session`, guarded `/prompt/v2` through `send_owner_prompt_observing`, direct `/prompt` and `/prompt/v2` | `console` without other origin information, or `telegram` with `source.msg_id` from `telegram_message_id` |
| Single and batch notices through `send_to_session`, launch notices and runtime continuations | `notice` |
| Terminal notification and agy wake through `send_mailbox_notice`, native mailbox wake | `mailbox` on the delivery record. A captured wake retains its notice class, switch and envelope id. It identifies no individual sender. |

The first three send helpers above converge on `send_observing`. Direct
structured submissions and launch or recovery paths also record evidence at
delivery. Notice envelopes retain the notice id used for deduplication. Peer
mail retains the mailbox message id and sending session. Ordinary prompts with
no source, unavailable evidence, changed bytes or expired evidence keep
`terminal` with null sender and message id. This includes direct pane input.
Import and reconcile never consume delivery evidence. Final rows are unchanged.

`--sender` accepts 1–64 ASCII letters, digits, dots, underscores or hyphens.
Credential-shaped labels are rejected. `telegram_message_id` is a string of
1–19 ASCII decimal digits starting with 1–9. It is unique only within one
Telegram chat. The archive stores no chat identifier, so `msg_id` alone cannot
identify a message across chats. `console` means the input arrived through the
Console API with no other origin given. It does not establish where the text
was typed. These caller-supplied labels are not proof of identity. Never use
them for admission, authorization, receipt identity or deduplication. Keep
message content and secrets out of origin fields.

## Conformance

A contract test over the fixtures must:

- accept every row of `rows-valid.jsonl` (all four `cls` values, an image
  reference, a `cancelled` row) and every required field;
- reject each file under `invalid/` (missing `v`, `id` or `ts`; a `ts` without
  milliseconds or not in UTC; an inline image; an unknown `cls`; a `peer` row without `source.msg_id`);
- derive each id in `expected-keys.json` from the listed payloads and
  transcripts;
- treat `dedup-collision.jsonl` as one record with the first row winning, and
  `final-supersede.jsonl` as one record whose winner is the later row with text;
- find two distinct `human` ids for the turn with a queued prompt (Claude) and
  for the turn with an added `user_message` (Codex), and none for the excluded
  `isMeta` row;
- skip the cut-off last line of `truncated-last-line.jsonl` and read the rows
  before it.
