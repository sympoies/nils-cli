# Conversation archive v1

Design contract for [#4730](https://github.com/sympoies/nils-cli/issues/4730).
It is the schema that the writer in this crate, the agy and send-origin capture
([#4731](https://github.com/sympoies/nils-cli/issues/4731)), the transcript
reconciler and backfill importer
([#4732](https://github.com/sympoies/nils-cli/issues/4732)), and downstream
search tools build against. It is frozen as v1 before any writer code.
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
| `ts` | string | UTC RFC 3339 with exactly three fractional digits and a `Z` suffix, for example `2026-12-14T03:04:05.678Z`. Any other form is invalid. |
| `turn_id` | string | Provider turn id: Codex `turn_id`, Claude `prompt_id`. For `peer` and `notice` rows, the id of the turn that was running or most recent when the row was written. |
| `role` | string | The session record's `role`. A session without one uses `_unassigned`. |
| `session_id` | string | The agent-session session id. |
| `provider_session_id` | string or null | The provider's own session or thread id when known. |
| `provider_msg_id` | string or null | The provider's own message id when known. Live capture usually has none; a reconciler may fill it. It is not part of the dedup key. |
| `host` | string | Short hostname of the writing host. |
| `harness` | string | `claude`, `codex` or `agy`. Required on every row (agent rows must carry it; user rows carry it so the key is derivable). |
| `speaker` | string | `user` or `agent`. |
| `who` | string or null | User rows: the sender label, either a configured operator name or the sender session id for peer mail; `null` when unattributed. Agent rows: `null`. |
| `cls` | string | `human`, `peer`, `notice` or `final`. |
| `source` | object | `{ "kind": <string>, "msg_id": <string or null> }`. `kind` is `terminal`, `console`, `telegram`, `mailbox`, `notice` or another transport label. `msg_id` is the mailbox or notice message id when one exists. |
| `text` | string | The user text, or the agent's final answer for the turn, after redaction. |
| `capture` | string | `hook`, `bridge`, `reconcile` or `import`. |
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

### Classes

| `cls` | `speaker` | Meaning |
| --- | --- | --- |
| `human` | `user` | A prompt typed or sent by a person. |
| `final` | `agent` | The agent's final answer for the turn, or the empty answer of an interrupted turn. |
| `peer` | `user` or `agent` | A mailbox body read by the session (`user`, `who` = sender session id) or sent by it (`agent`). |
| `notice` | `user` | An agent-session notice injected into the session. |

### Never stored

Thinking or reasoning, tool calls, tool results, intermediate or commentary
output, and inline image data. `text` for a `final` row is exactly the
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

joined by the single character `|`. The four inputs contain no `|` (ids are
opaque provider tokens; a value containing `|` makes the row invalid). A
missing `provider_session_id` is not allowed in the key: capture without one
uses the agent-session `session_id` in its place, for every row of that
session.

Live capture and a later transcript reconciler must derive the same key for the
same turn, so the turn component uses only values that are present in both the
live payload and the provider transcript. The provider message id is never an
input.

| Harness  | `provider_session_id`                    | Turn component for `human` and `final` | Source in live payloads                                          | Source in the provider transcript                                            |
| -------- | ---------------------------------------- | -------------------------------------- | ---------------------------------------------------------------- | ---------------------------------------------------------------------------- |
| `claude` | hook `session_id`                        | hook `prompt_id`                       | `UserPromptSubmit`, `Stop` and `Interrupt` all carry `prompt_id` | the user row's `promptId` field                                              |
| `codex`  | hook `session_id`, or notify `thread-id` | hook `turn_id`, or notify `turn-id`    | hook `turn_id`; notify `turn-id`                                 | the rollout `turn_id` of the turn's `task_started` and `turn_context` events |
| `agy`    | defined by #4731                         | defined by #4731                       |                                                                  |                                                                              |

Findings the fixtures pin:

- **Claude's `prompt_id` is in the transcript, on user rows, as `promptId`.**
  Assistant rows do not carry it. A reconciler derives a `final` row's turn
  component from the `promptId` of the nearest preceding user row that is a
  human prompt (not a tool result), and the `final` row's text is the last
  assistant `text` block that follows it. See
  [claude-transcript.jsonl](fixtures/conversation-archive-v1/transcripts/claude-transcript.jsonl).
- **Codex's `turn_id` is the same value in the hook, in notify (`turn-id`) and
  in the rollout.** The Stop hook and notify for one turn therefore collapse to
  one `final` record. The rollout shape in the fixture is synthetic; #4732 must
  confirm it against each pinned Codex version and report a version where
  `turn_id` is absent.
- **`peer` and `notice` rows** use `source.msg_id` as the turn component, since
  mailbox and notice messages are not turns. Capture always sets it for these
  classes.
- **A hook payload without a turn id** (for example an older provider build)
  uses `text:<sha256 of the redacted text>` as the turn component, so a replay
  of the same payload still collapses. A reconciler never matches such a row;
  it may coexist with a reconciled duplicate. This is the only fallback.
- **An interrupted turn** writes a `final` row keyed like any other `final` row
  for that turn. If the provider later also delivers a Stop, the first row wins.

[expected-keys.json](fixtures/conversation-archive-v1/expected-keys.json) lists
the inputs and resulting ids, with the payload and transcript fixtures that
yield each.

Readers treat rows with the same `id` as one record. The first one in file
order wins; across files, the earlier `ts` wins and a tie is broken by the
lexicographically smaller `host`.

## Layout

```text
<archive dir>/<role>/<YYYY-MM>.<host>.jsonl
<archive dir>/<role>/<YYYY-MM>.<host>.jsonl.zst
```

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

### Fail open

A failed write never fails or blocks the turn or the hook. The row is written
as one file `<id>.json` (mode `0600`) in a spool directory beside the archive,
`<archive dir>.spool/`. The next writer call, or the reconciler, drains the
spool by appending each row and deleting its spool file; the `id` makes a retry
idempotent.

### Readers

A reader skips a final line that does not parse as JSON. Any other unparsable
line is a corrupt row: it is skipped and reported, and does not stop the read.

## Redaction

Before every write, the existing secret redaction runs on `text` and the number
of redactions is recorded in `redactions`. The raw value appears nowhere under
the archive or spool directories. Redaction runs before the turn component
fallback and before any truncation.

## Monthly close

A month that ended at least 7 days ago is compressed to
`<YYYY-MM>.<host>.jsonl.zst` with `zstd -19`. Before the original is removed,
the output passes `zstd -t` and its decompressed line count and SHA-256 equal
the original's. A row that arrives after a month is closed is appended as a new
zstd frame to the `.zst` file, so the file still decompresses as one stream and
`rg -z` can search it.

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
  an `[archive]` table with boolean keys named as in the table and an optional
  string `dir`.
- Environment: `AGENT_SESSION_ARCHIVE_<NAME>` with the upper-cased switch name
  (for example `AGENT_SESSION_ARCHIVE_MAIL_IN=1`), accepting `1`/`0` and
  `true`/`false`; and `AGENT_SESSION_ARCHIVE_DIR` for the directory.

## Capture rules

- **Claude:** `UserPromptSubmit.prompt` writes a `human` row; `Stop.last_assistant_message`
  writes a `final` row; `Interrupt` writes a `final` row with
  `stop_reason: "cancelled"` whose `text` is the payload's
  `last_assistant_message` when present and the empty string otherwise.
  Nothing is made up. Model, effort and account come from the payload, else the
  session record.
- **Codex:** the prompt (hook `prompt`, else notify `input-messages` joined with
  `\n`) writes a `human` row; the final answer (Stop `last_assistant_message`,
  else notify `last-assistant-message`) writes a `final` row. Hook and notify
  for one turn share a key; the first row wins. `Interrupt` behaves as for
  Claude.
- Until send-origin attribution lands, user rows use `source.kind: "terminal"`
  and `who: null` when the origin is not known.
- `human` and `final` rows with empty `text` are not written, except the
  interrupt `final` row.

## Conformance

A contract test over the fixtures must:

- accept every row of `rows-valid.jsonl` (all four `cls` values, an image
  reference, a `cancelled` row) and every required field;
- reject each file under `invalid/` (missing `v`, `id` or `ts`; a `ts` without
  milliseconds or not in UTC; an inline image; an unknown `cls`);
- derive each id in `expected-keys.json` from the listed payloads and
  transcripts;
- treat `dedup-collision.jsonl` as one record with the first row winning;
- skip the cut-off last line of `truncated-last-line.jsonl` and read the rows
  before it.
