# Serve history and archive v1

Part of [Serve API v1](serve-api-v1.md). Its scope and shared rules also apply here.

## History operations

The proposed [History row classes v1](history-row-classes-v1.md) contract pins
the next display-only classification of runtime commands, compaction events
and machine notices, with a public schema fixture for consumer coordination.
It is design-only; the behavior below describes the currently implemented
history projection until its implementation slices merge.

### Initial prompt identity

History and prompt preview reads resolve the private
[initial prompt receipt](session-notices-v1.md#initial-prompt-origin)
for the pinned Claude or Codex conversation. A consumer that needs origin
can request the first page, then read the session's private receipt on
the target host. A submitted receipt can remain pending until a complete
first input is available within the bounded scan.

For example, when two user rows contain identical prompts, use only the
accepted byte offset and SHA-256 of that JSONL payload after verifying the
launch and conversation. A different payload at that offset invalidates
the match. Never search forward for another copy. An ordinary launch
still has a user row, including when its text contains a notice header.
Only a verified notice launch receives notice presentation. Message IDs,
cursors, typed parts and authorization are unchanged.

### Provider session history

`GET /history/sessions` returns a bounded, cursor-paged catalog of Codex, Claude and bound agy provider
sessions. DSH launch profiles are retired, so serve does not configure a DSH history source. Optional `q`
searches session metadata including exact archived/managed title, bounded
first-user-prompt preview when the provider scan supplies one, provider session id, provider,
launch-profile id, cwd/repository label, machine, and timestamps.
For a full Claude or Codex session UUID, the directly resolved session appears first,
independent of the catalog scan budget, followed by matching scanned metadata.
The exact session is not repeated. `truncated` describes the bounded scan, and
pagination retains this order.

For Codex, the daemon checks rollout filenames in today's local `YYYY/MM/DD`
directory under each configured sessions root. For UUIDv7 it also checks the
local and UTC dates encoded by the ID, visiting each distinct day once. Only
`rollout-*` files ending in `-<id>.jsonl` are candidates. The resumable session
metadata must identify the requested session. Partial queries use the catalog.

Catalog refreshes share a two-second default deadline and a 10,000-entry
discovery budget across configured roots. Registry entries, directory entries
and named-file probes count against that budget. The daemon reads archive and
star metadata first. These reads and ancestor-directory stamps have separate
entry caps and share the deadline. Registry documents and resume sidecars
are each limited to 1 MiB.

The daemon inspects managed Claude transcripts before ordinary transcripts
and directory stamps. A private identity stays pinned to its validated root.
For one managed identity the daemon checks its filename in each project.
For multiple identities it matches filenames against the set of IDs in
batches across projects. It finishes these batches across all roots before
scanning subdirectories inside Claude projects. The general scan reuses
files found in that pass.
Only validated transcripts produce rows, attributed to their configured source.

Discovery takes bounded turns across roots. It visits Codex date directories
newest first and Claude projects by descending directory modification time.
Claude projects take turns within a root, as do their subdirectories.
It inspects the ordinary transcripts it found by descending **file**
modification time across all roots. Ties use configured source order and
then lexical path. Overlapping sources retain their original attribution.
These priorities govern discovery and inspection. The list still puts
starred conversations first and uses the same cursor order.

If discovery or inspection runs out of entries or time, the response reports
`truncated: true`. Priority applies only to files reached within those limits.
Appending to an old transcript can leave its directory's modification time
unchanged, so a recent conversation in an older directory may be missed.
Catalog snapshots remain cached for 30 seconds.

The query never searches arbitrary conversation text or the latest-user-prompt preview. Optional
`provider`, `cursor`, and `limit` further bound the
result. Each item may add `first_user_prompt_preview` and `last_user_prompt_preview`; both are bounded
response-only text and may be absent when provider-aware parsing cannot identify a human-submitted prompt
within the read budget. `prompt_preview` remains the backward-compatible alias for the first-user
preview.

A matching managed record enriches `title` only through the exact provider/profile/session history
identity; archived metadata stays authoritative, and provider-only historical records do not invent a
Console title. `data.capabilities` explicitly advertises `metadata_search: true`, `full_text_search:
false`, `transcript_messages: true`, `latest_message_paging: true`, `archive: true`, and `star: true`,
and `resume: true`.

Starred sessions lead the page, newest star first, and the unstarred remainder
follows in the retained recency order. Each item may add `starred_at`. Cursors
stay opaque: the current form is `v2` and carries the star, while a `v1` cursor
minted before stars existed is still accepted and resumes as unstarred.

Latest-prompt enrichment is limited to the returned catalog page, uses at most
1 MiB per transcript and 16 MiB across one page, and is cached in process by
transcript path, size, and modification time. It never adds a full-catalog
transcript-body scan.

Retained DSH provider history is not listed or resumed by the serve API. Remove
retired DSH launch profiles from the daemon configuration.

Rows optionally carry `row_class: "runtime_command"`, `"shell_command"` or
`"compaction"` under [History row classes v1](history-row-classes-v1.md).
Compactions retain one boundary-anchored row, with the bounded summary in `text` and truncation metadata
in `compaction`; their separate summary record consumes no visible row.

`GET /history/sessions/{history_id}/messages` resolves the opaque history id inside the daemon and
returns normalized `user`/`assistant` text messages, verified machine `notice` messages and Codex `goal` creation objectives in bounded
pages. Injected AGENTS and Goal continuation context are excluded. Claude user messages include prompts
the user sent while a turn was running (`queued_command` attachments); queued task notifications, peer
messages, auto-continuations, meta or machine-markup prompts, and agent-session mailbox reminders are
excluded, except the recognized Claude shell-escape (`!cmd`) rows. Those are shown as `shell_command` rows
with a `shell_command` object ([contract](history-row-classes-v1.md#claude-shell-escape-rows)).
A slash command that Claude Code records as command markup is shown as typed (`/name args`),
once; local-command output and interrupt markers recorded as `user` rows are excluded.

A Claude native notice is a separate `role: "notice"` message only when the
daemon joins an immutable successful producer receipt to the exact provider
session/profile, native row UUID, physical byte offset and raw-row/body digests.
A marker, plugin name or self-asserted envelope id is never authority. Unbound
system rows remain excluded; invalid, unknown, conflicting or changed proof is
not downgraded to a user or assistant message. Ordinary human messages with a
notice header remain user messages.

Codex machine notices use the same bounded attestation owner. Their additive
proof joins a preclaimed baseline, full runtime/provider/account binding and
provider client id to a unique physical response row and its id-bearing event.
The closed slice and rejection rules are defined in
[session notices](session-notices-v1.md#daemon-continuations-and-machine-history).
The response row retains its original id and offset; the event is not a
replacement display row. Acknowledgment or matching text alone grants no role.
An unconfirmed attempt stays consumed/unknown and cannot authorize replay.

Notice `text` is the complete exact envelope, including header, blank line,
trailing spaces and final LF. It is not trimmed or truncated. Message id,
timestamp, chronological row order and physical-offset cursor semantics retain
their existing meanings in forward/latest/older pages. Notices carry no images,
attachments, public receipt token or structured duplicate body, including when
`parts=v1` is requested. The internal history binding persists outside session
deletion; archive does not rewrite the provider row. Missing or changed physical
proof cannot be reconstructed by matching similar text. A temporarily locked or
corrupt notice ledger returns a bounded history-read error without advancing a
cursor, rather than silently skipping bound rows.

A [batch notice submission](session-notices-v1.md)
is one provider row that these pages return as one row per item, in order, with
the item's own text and `created_at` timestamp.

Mailbox reads and acknowledgements add a second, display-only kind of `role: "notice"`
message to the same pages; see [Mailbox read events v1](mailbox-read-events-v1.md).

These messages are excluded from outbox acknowledgment, last-user previews,
stuck/pending reconciliation, unread/attention signals and automatic title input.
Native notices keep their own receipt association.

Codex and Claude user messages may include an optional `prompt_request` object
with `request_id`, `session_id`, and `session_incarnation`. For Codex the daemon
joins the provider's accepted turn identifier to a keyed receipt. For Claude the
daemon binds a whole user turn verified against the dispatch baseline for that
receipt. These values match the receipt API. Clients must treat absence as
unbound and must not infer a match from adjacent or identical text.

A busy-session shell-escape command is first recorded as a queue enqueue, which is not a row. The
`<bash-input>` row it later produces is a `shell_command` row; the enqueue stays a known gap of the
row class contract.

Queue bookkeeping (`queue-operation`) never adds a message, so a queued prompt appears once. The retained
default `direction=forward` uses `next_cursor` as before. `direction=latest` accepts no cursor, reads one
at-most-16-MiB window from the selected transcript tail, and returns the latest page in chronological
order. `direction=older` requires the prior `older_cursor`, reads only bytes before that line boundary,
and returns the preceding chronological page plus a new optional `older_cursor`.
Claude compact pairs use physical paging positions independently of their stable
row ids: command at the boundary, compaction at the echo. Bounded adjacent context
can extend beyond a requested cursor to resolve that pair. See the
[ordering and upgrade-boundary contract](history-row-classes-v1.md#compaction-summary-and-paging).
Reverse reads retain the
10,000-line and two-second message limits. The browser receives neither provider transcript paths nor raw
provider JSONL records.

For agy 1.6.0, history reads `transcript_full.jsonl` for the bound managed
conversation. The list shows the latest user request as the agy session's
prompt preview, projected from the same rows as the messages route; assistant
replies and every other row class stay out of the preview, and an incomplete
trailing row never becomes it. The messages route shows
user requests, assistant replies and tool names. The final completed planner reply represents the end
of the turn. Every page excludes incomplete lines. File offsets distinguish rows with repeated step indices.
A replaced or truncated transcript invalidates its old cursors.

Bound agy sessions are found only from managed agy sessions whose conversation
id was captured at the ACP handshake; the daemon never scans the agy data
directory for them. A bound session whose transcript path is unsafe (a
symlink, a hard link or not a regular file) stays in the list, while its
messages route returns the generic 500 `history-read-failed` with no path or
reason. A missing transcript is not listed unless shell command rows exist.
When the catalog has seen a managed binding without history, a query for the
full conversation UUID, with or without `provider=agy`, rechecks that binding.
If the first transcript has appeared, the query and subsequent messages read
can see it without waiting for the 30-second snapshot to expire.

Pages report oversized rows and incomplete tails as follows:

| Case | Forward | Latest and older |
| --- | --- | --- |
| Complete row of 1 MiB or more | Skipped with no placeholder; paging continues after it | Skipped with no placeholder |
| Row longer than 16 MiB | Rows before it are returned. The page that starts at that row fails with HTTP 500 `history-read-failed`, and a retry fails the same way. A row that only crosses the end of one window is not affected: the next page starts at its beginning and handles it normally | The row is not shown. A page blocked by such a row returns HTTP 200 with no messages and the same `older_cursor` it was asked for, so paging repeats the same empty page. Only a window that holds no line boundary, such as a latest read whose unfinished tail is longer than 16 MiB, returns an empty page with no `older_cursor`, which looks like the start of the history |
| Last row without a newline | Not returned. `next_cursor` stays at the start of that row, and the row appears once its newline is written | Not returned. A later latest read shows it once it is complete |

Client polling for forward pages:

- An empty forward page with a `next_cursor` is not the end and not an error.
  It can mean an unfinished last row, or a scan that reached its line or time
  limit without a visible row.
- Poll again with the newest cursor after a delay, not in a tight loop. The
  cursor also covers the file length, so its text can change while its
  position does not. Do not compare cursors to detect progress.
- `next_cursor: null` means that every byte was read. There is no cursor to
  poll from; use `direction=latest` for later rows.

The older-page case above 16 MiB is a known limitation: a window holding no
line boundary returns an empty page with no `older_cursor`, so clients cannot
tell it from the start of the history, and a page blocked by a complete row
longer than 16 MiB returns the same `older_cursor` it was asked for, so
paging repeats the same empty page.

With `parts=v1`, agy planner calls include bounded summaries of structured
arguments. Missing input has an empty `input_summary`. The transcript has no
native call ID, so the planner's History ID and call position identify each
pair. Results follow calls in the same message, even at a page boundary.
Consecutive `GENERIC` model steps immediately after the planner occupy
one slot each in call order within the next 1 MiB. A gap or incomplete row
ends matching. Running steps and successful steps without output leave
their calls unknown. Error, canceled and invalid steps mark calls failed
even without output, in which case the summary is empty. History reserves
space for status and end times so results cannot displace visible calls.

Failed steps use the same masked and owner summaries as other results.
Their `content` may repeat the error message. History never emits the
separate `error` field, thinking or raw rows.

The agy 1.6.x planner transcript reports a model and no reasoning effort.
History does not infer effort from a model suffix, thinking or token counts.
Account identity remains separate from model metadata.

Managed agy history also includes [shell command rows](history-row-classes-v1.md#managed-agy-shell-escape-rows)
even before the first transcript exists. The private session ledger is bounded
to 32 MiB per conversation. The command and output each count toward the page
limit. They follow the last complete transcript line at recording time and
precede the next provider row. Equal offsets retain ledger order. Forward and
older cursors track both the transcript boundary and the shell position.
Discard previously cached agy cursors on upgrade and reload the first page.

Archiving a managed agy conversation keeps its history ID, title, profile and
stars. The private archive records the verified launch home so History can
read the same provider transcript without searching for other conversations.
Archive removes the session directory, including the shell command and output
ledger. Archived pages therefore contain no rows from that ledger. If the
transcript is missing, a fresh scan omits the row and a messages request
without a cursor returns `404 history-session-not-found`.

An archived agy row offers resume only with a readable transcript, a
recorded default or named account and no launch profile. An archive
without a known selection remains readable but cannot authorize resume.
The authenticated History resume route rechecks the
private archive, account home, workspace, transcript and writer exclusion
using the [exact-ID contract](serve-session-create-v1.md). It restores
the managed identity under the same collision rules as other providers.
After a fresh load, the current writer supplies the title and shell
ledger. A stopped source retained under another managed ID cannot override
that writer or its subsequent archive. History resume rechecks every
matching source for verified termination before launching. The opaque
History ID and stars stay unchanged.

Both history reads require the server bearer because conversation content is more sensitive than the live
list projection.

[History change stream v1](history-change-stream-v1.md) defines a separate
authenticated invalidation stream for Claude and Codex history.

### User text authorship

Every `role: "user"` message has an `author`, with or without `parts=v1`.
A missing field identifies an older daemon. Authorship is display information
and grants no permission. Other roles omit the field.

| `author` | Meaning |
| --- | --- |
| `person` | All text is attributable to a person. |
| `added` | All text came from the provider or a tool. |
| `unknown` | No text could be attributed, including a row with no text evidence. |
| `mixed` | Source blocks have different authorship, including known and unknown together. |

With `parts=v1`, each user text part carries its own `author`. Non-text parts
omit it. A block containing inseparable typed and added text is `unknown`.
Only a row can be `mixed`. The row accounts for all original text blocks,
including those beyond the returned parts or text limits. Missing or
misaligned Codex metadata alone cannot establish human authorship.

Example with selected response fields

```json
{
  "role": "user",
  "author": "mixed",
  "text": "Explain this\n<system-reminder>context</system-reminder>",
  "parts": [
    { "kind": "text", "author": "person", "text": "Explain this" },
    { "kind": "text", "author": "added", "text": "<system-reminder>context</system-reminder>" }
  ]
}
```

### Typed parts

Clients may opt into typed transcript parts with `?parts=v1` on the messages route. Each message then
adds an ordered `parts` array, including an empty array when no typed part is available. Parts include
visible `text`, `tool_call`, `tool_result`, `image`, `file`, `question`, and recognized `notice` records. Every
part carries the provider item `id` and its timestamp when available. Claude assistant thinking blocks
with non-empty plaintext appear in order as text parts with `presentation: "summary"`; empty and redacted
thinking are omitted, and signatures are never used. Tool input and result summaries
are capped at 2,048 characters and redact path-like values and sensitive input fields. Typed output is
capped at 64 KiB per message. `tool_call.status` is `unknown` when a matching result is not found in
the returned page or the following 1 MiB transcript context; a result sets `completed` or `failed`,
with `started_at` and `ended_at` when provider timestamps are available. Image `ref` values are opaque ids for the authenticated image route;
`mime` and `bytes` may be absent when the source does not safely expose them. The `parts` query value
is versioned and unknown values are rejected. Without it, the existing response shape is unchanged.

Tool parts carry two display forms. `tool_call.input_summary`, `tool_result.summary`,
and `question.text` retain their path/URL and sensitive-key masking. Their optional
siblings `owner_input_summary`, `owner_summary`, and `owner_text` preserve paths,
working directories, repository slugs, and URLs, while applying the same
credential/secret-key masking.

Both forms mask values of credential-named assignments (`KEY=value` and
`KEY: value`) and flags (`--password=value` and `--password value`), using the
credential-key policy. Userinfo passwords are masked with or without a URL scheme
while preserving username and host context. Credential-named URL query values,
including `access_token` and percent-encoded credential names, are masked wherever a URL
appears in a word, including after `=`. Both forms also apply the shared
`nils_common::redact::redact_text` assignment and bare-token rules (for example,
GitHub, OpenAI, Slack, and bearer token shapes), using `[redacted]` markers.

Credential masking does not depend on path/URL detection; existing path/URL
masking remains in effect for the masked form. An owner sibling is omitted,
never null, when its bounded value equals the corresponding masked field. An absent question text has
no owner sibling. Ordinary visible text parts have no owner sibling.

Each form is truncated independently from its own text: tool summaries are capped
at 2,048 Unicode characters and question text at 4,096. The result's `truncated`
flag continues to describe the masked summary. Both forms count toward the same
64 KiB serialized message-parts budget and the 256-part limit. Consumers must not
use the masked text's offsets to truncate the owner form.

These fields travel through history HTTP `parts=v1` responses. The runtime
carries both forms and does not determine viewer identity. The consumer selects owner text only for the
session owner or an owner-equivalent principal and selects the masked form for
other viewers; absence of an owner sibling means both bounded values are equal.

Claude Code typed parts are projected only from transcript records tagged with version `2.1.x`; records
with missing or other versions remain available through the existing text and image projection. Codex
typed parts are projected only when the session metadata records a `0.x.y` CLI version, and are gated
by recognized `response_item` and `event_msg` record shapes. Missing or other Codex versions and
unrecognized record types are omitted. The `history-parts` fixtures pin the supported Claude Code
`2.1.x` and Codex `0.x.y` ranges.

Message pages also carry bounded optional image descriptors, including image-only
messages. [History images v1](history-images-v1.md) owns the authenticated binary
read route, source/path boundaries, byte limits and deleted/unavailable outcomes.

`POST /history/sessions/{history_id}/star` sets or clears one star, keyed by the
history id the daemon itself minted: the body is `{ "starred": <bool> }`, the id
is resolved against the catalog first, and an id that names no history session is
a not-found rather than a stored record. The response carries `history_id` and
`starred_at`, which is null once the star is cleared. Clearing a star that was
never set is a success, so a repeated toggle from two clients settles.

A Claude or Codex session listed by an exact session-id query can lie beyond the
catalog scan limit. Star, resume and messages recheck the directly located
transcript under its configured source. It must still be a regular file with
the same provider identity. Claude project directories and Codex date directories
must not be symlinks. Resume re-reads metadata from the transcript. A row that
fails those checks, or was never listed by exact id, resolves only through the
bounded catalog.

`POST /history/sessions/{history_id}/resume` accepts an empty body or a JSON
object with the [Start inputs](lifecycle-decisions-v1.md#native-writes)
`request_id`, `work_id` and `lifecycle_managed`. Supply a UUIDv7 before
the first attempt to identify a retry after a lost reply. The daemon scans
the owning provider source again, recomputes the opaque history identity, and
derives provider id, cwd, profile, executable, and canonical resume arguments
only from trusted server-side metadata. Codex and Claude use their existing
provider-import behavior. DSH history resume returns
`history-resume-not-supported` and does not create a session.

A conversation keeps one managed identity across archive and resume. Archive
records the managed session id and structured title state beside the title.
History resume reuses that archived session id when no session directory holds
it, so peers that address the conversation by id keep reaching it, and restores
the archived title and title state. An archive written before the session id
was recorded, or an id another session now holds, falls back to a newly
allocated id. When a live managed record already owns the conversation, resume
launches nothing and returns `history-session-live` with that session's `id` in
the error details, so one conversation never runs under two session ids.

For Claude and Codex, archive records the binding in `archived.account` as
`{"named":"<account name>"}` or `"default"` for the host login. It stores no
credentials, tokens or account directories. A broker-selected default with a
name is a named binding. Resume checks that name with the local broker before
launch and uses the same account even if the broker default has changed.
If the account is unavailable, the daemon returns HTTP 503
`history-resume-account-unavailable` without starting a session.

A successful resume returns `data.original_account_known` alongside
`data.session`. It is `true` for a named binding or a recorded host login.
For Claude and Codex, when the archive has no account field or the
conversation has no archive, resume normally uses the host login and
returns `false` so the client can warn that the original account is
unknown. If the destination
[requires a Claude account](../runbooks/session-lifecycle.md#requiring-a-claude-account),
Claude resume rejects both an unknown account and a recorded host login
before checking the launch profile.

The history-resume boundary uses this bounded status mapping: 404
`history-session-not-found`; 409 `provider-session-already-running` or
`history-session-live`; 422
`history-resume-not-supported`, `history-resume-identity-mismatch` or
`claude-account-required`; 503
`history-resume-profile-unavailable` or `history-resume-account-unavailable`; and 500
`history-read-failed`. Errors raised after trusted launch admission retain the
existing managed-session startup error contract.

`POST /sessions/{id}/archive` requires `expected_session_incarnation` and accepts an optional `starred`
boolean, which stars the session as it lands in history and is reflected as `archived.starred_at`. Older
clients omit it. The archive itself is already committed when the star is written, so a star that cannot
be stored is reported as unstarred rather than failing the completed archive. It writes private,
mode-0600 Console metadata for the captured provider session and then runs the existing verified session
deletion path. A changed incarnation returns a conflict. If verified deletion fails, the new archive
metadata is rolled back and the live record remains retryable.

Only an absent Claude or Codex binding records the host login. If a stored
binding is invalid, archive returns HTTP 422 `claude-account-binding-invalid`
or `codex-account-binding-invalid` before writing archive metadata or removing
the managed session record.

With [lifecycle enforcement](lifecycle-decisions-v1.md#native-writes)
enabled, include the original `request_id` in the JSON body of DELETE,
archive and destructive maintenance. A confirmed
delete retry reports `deleted: true` and `outcome: "Complete"`. A reused
session ID cannot redirect an old close operation to a new runtime.

Archive never deletes or rewrites the provider transcript. Existing `DELETE /sessions/{id}` remains the
distinct permanent Console-record removal operation and likewise does not delete provider history.

With enforcement off, an authenticated DELETE may omit the body or
send a JSON object with an optional `request_id`, for example `{"request_id":"close:17"}`. Use 1 to 128
ASCII letters, digits, dots, underscores, colons or hyphens. A malformed
body, explicit null, duplicate key, unknown field or invalid key returns
HTTP 400 before deletion. Keep `orphan_children` in the query. With lifecycle
enforcement off the key is validated only and provides no replay guarantee.

Both routes refuse a session that sessions on this machine still name as their
parent: HTTP 409 `session-has-live-children`, with
`details.children` and `details.scope`, before anything is archived or
deleted. The archive body's optional `orphan_children: true`, or
`DELETE /sessions/{id}?orphan_children=true`, closes it anyway; any other query
key or value fails with HTTP 400 `invalid-query`. On success
`deleted.children` reports `{scope, orphaned}`. See
[Session lineage and work v1](session-lineage-work-v2.md#closing-a-parent).

`GET /sessions` advertises additive `history`, `archive`, `group_archive`, and
`history_star` capabilities. Older daemons omit them and do not serve these
routes.

### Local preview read

`agent-session previews <id> [--rows N] [--parts v1] [--format json]` prints one
session's list `last_prompt` projection and its History START and LATEST rows
without the daemon or a serve credential. It reads local state and returns
what serve already projects.

The command may atomically update a private `preview-source.json` beside the
managed session record. The cache holds transcript paths and discovery
metadata. The normal readers still read prompts and History rows from the
selected transcript. A change that could affect which transcript is selected
causes full discovery. A Claude account may share the configured History tree
through a `projects/` symlink. The cache checks that both paths still resolve
to the same tree before and after reading. A runtime account with a separate
tree uses full discovery.

The command shares serve's code. The `last_prompt`, `last_message` and
`last_prompt_state` fields come from the same enrichment that `GET /sessions`
runs, with the same eligibility (a running Codex or Claude session) and the same
bounds. The CLI waits up to 15 seconds for a `pending` cold recovery to become
`current`, then reports the state it has. `last_prompt_continuity` is a
per-process token and differs between the CLI and a running daemon.

`start` holds the first `--rows` rows (default 50, bounded like the route) in
transcript order, and `latest` the newest `--rows` rows. Both come from the call
behind `GET /history/sessions/{id}/messages` with `direction=forward` and
`direction=latest`, so each row keeps its `role` and `row_class`
(user, notice, runtime command, shell command, compaction). `--parts v1` adds the
`parts` shape that `?parts=v1` returns. A session without a captured provider session id
returns empty `start` and `latest`; an unreadable transcript sets
`history_error`.

This is a separate command because `show` is already the attach-command printer
(`command`), and `list` is a bulk read whose output mirrors `GET /sessions`.

## Managed file parts

With `parts=v1`, quoted absolute paths in supported user prompts may also produce
`file` parts for non-raster managed uploads owned by the history session. Each
part has a row-bound `id` and `bytes` (the regular file size). `original_name`
is the sanitized original basename when valid upload metadata exists; `mime`
is inferred from recognized file extensions (`text/plain` for `.txt`,
`application/pdf` for `.pdf`) and omitted otherwise. `original_name` is omitted
when metadata is absent or invalid. The
quoted path remains in the text part. File parts follow the other parts in source
order; they are display metadata, not download authority. See the
[file part fixture](fixtures/history-file-part-v1.json).

The same session ownership, no-follow open and 8 MiB size boundary used for
image uploads applies. Paths with raster image extensions stay on the existing image path.
Foreign-session uploads, outside paths, symlinks,
non-regular files and oversized files have no file part. Raster image handling
is unchanged. Descriptors are recomputed on each history read and remain stable
while the transcript and upload are retained. The usual parts count and byte
limits apply.

## User history audio

User prompts can carry an optional `audio` array alongside `images`, with or
without `parts=v1`. It is absent on assistant, tool, notice and injected
context rows and when there are no candidates. The original text, message ID,
paging and existing `file` parts stay unchanged. A quoted upload can produce
both a file part and an audio descriptor.

The daemon recognizes bare and shell-single-quoted absolute POSIX paths
ending in `.ogg`, `.oga`, `.opus`, `.m4a`, `.mp3` or `.wav`, ignoring case.
It keeps the first occurrence of each canonical path, up to 16 per row.
Each descriptor carries an opaque `id` and a sanitized basename
(`original_name`). Only playable files include `bytes` and `mime`. The ID
uses the image selector grammar and fits in 96 ASCII bytes. It binds the
history segment, physical row, source position and file identity, including
the canonical path, size and high-resolution modification time.

Upload the file with `POST /sessions/{id}/attachments` and include the returned
path in the prompt. For example, a voice message can end with the path alone
on a new line after the transcript and optional caption. The daemon requires
the existing live or archived session binding for the history and opens only
regular files in `<state>/sessions/<id>/attachments/` without following
symlinks. A shared bridge directory, the working directory and prompt labels
grant no access. Shared files remain listed without playback metadata.
There is no additional root setting.

`GET /history/sessions/{history_id}/audio/{audio_id}` takes the server bearer
and the two opaque IDs. It rechecks the row, ownership and file on every
request. The size limit is 16 MiB inclusive, checked before reading. Content
determines the type. Ogg Opus and Vorbis use `audio/ogg`, MP3 uses
`audio/mpeg`, audio-only ISO-BMFF uses `audio/mp4` and RIFF/WAVE uses
`audio/wav`. Video tracks are refused.

HTTP 200 returns the complete original bytes even for a `Range` request,
with the detected `Content-Type`, exact `Content-Length`,
`Content-Disposition: inline`, `X-Content-Type-Options: nosniff` and
`Cache-Control: private, no-store`. The response carries
`x-history-audio-role: user` once the user row resolves, including on
refusals. Descriptors contain no paths. Refusal bodies contain neither
paths nor filenames.

| Status | `error.code` | Condition or `error.reason` |
| --- | --- | --- |
| 401 | Existing bearer error | Missing or invalid bearer |
| 404 | `history-audio-not-found` | Malformed or unknown selector, including a changed row |
| 404 | `history-audio-deleted` | The owned reference resolves but the file is gone |
| 422 | `history-audio-unavailable` | `outside-allowed-roots` for unproven ownership, traversal, symlinks or non-regular files |
| 422 | `history-audio-unavailable` | `unsupported-type` for unsupported or malformed content or a video track |
| 422 | `history-audio-unavailable` | `too-large` for a file over the limit |
| 422 | `history-audio-unavailable` | `source-changed` for a changed or replaced file |
