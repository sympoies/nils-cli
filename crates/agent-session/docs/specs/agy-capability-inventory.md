# agy ACP capability inventory

This is the sanitized inventory record for
[#4391](https://github.com/sympoies/nils-cli/issues/4391). It verifies the
[capability inventory gates](agy-provider-design.md#capability-inventory-gates)
of the [Antigravity CLI provider design](agy-provider-design.md) against the
real `agy` CLI. Each later implementation slice must cite the inventory rows
it depends on. The raw sanitized evidence with its digests remains in the
[inventory comment](https://github.com/sympoies/nils-cli/issues/4391#issuecomment-7353341108).

## Observation conditions

- `agy` 1.5.22 on a Linux host, 2026-12-03.
- One disposable conversation in a scratch working directory,
  `agy acp --sandbox`, mode `default` (no skip-permissions, no auto-accept),
  session-default model `gemini-4-hydrogen-high` (`agy acp` has no `--model`
  flag).
- The test client offered filesystem read only and no terminal.
- Synthetic prompts; only shapes are recorded, never conversation content.
- Most rows are a single observation, not a reliability rate.

## Inventory

| # | Capability gate | Verdict | Observed shape |
| --- | --- | --- | --- |
| 1 | Version, help | supported | 1.5.22. `acp` flags include `--add-dir`, `--agent`, `--app-data-dir`, `--gemini-dir`, `--log-file`, `--login`, `--process-per-session`, `--sandbox`, `--stdio`, `--dangerously-skip-permissions`. `conversations`: `list` (`--limit`, `--sort`), `clean [id...]` (`--dry-run`, `--yes`, `--older-than`, `--min-size`, `--keep-recent`), `compact`. |
| 2 | ACP handshake, session id | supported | `agentCapabilities`: `loadSession: true`; `promptCapabilities` image + embeddedContext, no audio; `sessionCapabilities` resume, close, load, list, additionalDirectories; `auth.logout`. `authMethods`: `oauth-personal`, `oauth-business`, `gemini-api-key`, `agent-platform`. `session/new` returns a UUID `sessionId`, `models`, `modes` (`default`, `accept-edits`, `auto`, `plan`), `configOptions` (model, thought_level, mode), `_meta.antigravity.tier`. The id is in `agy conversations list` before any prompt and names the on-disk files. |
| 3 | Turn span, terminal outcome, permission | supported, with gaps | Response `{stopReason, usage}`; usage keys `inputTokens`, `outputTokens`, `thoughtTokens`, `cachedReadTokens`, `cachedWriteTokens`, `totalTokens`. Updates seen: `agent_message_chunk`, `agent_thought_chunk`, `usage_update`, `session_info_update`, `available_commands_update`, `tool_call`, `tool_call_update`. Updates carry `sessionId` (tool ones also `toolCallId`); no turn or message id, and the user message is not echoed live. "List files" used a terminal command → `session/request_permission` (kind `execute`, options `allow_once`, `reject_once`; `rawInput` keys `CommandLine`, `WaitMsBeforeAsync`, `toolSummary`). On deny: tool update `failed`, response `end_turn`, transcript row `CANCELED`. |
| 4 | Cancellation | supported | `session/cancel` while streaming (4 s in) → prompt response `stopReason: cancelled` in 0.01 s; no updates in the next 15 s; next prompt worked. Not tried during a pending permission or a running tool. |
| 5 | Idle proof | unknown beyond the prompt response | No idle event or state in ACP; no updates in 45 s / 30 s / 20 s windows after responses. Asked to background `sleep 25`: the response arrived 32.8 s later (after the command's duration), nothing followed; the transcript keeps a `RUNNING` tool row that is never rewritten, then a `SYSTEM_MESSAGE` row. Untested candidate: `conversation_summaries.db` has `status` and `not_fully_idle` columns (values not read). |
| 6 | Restricted profile persistence | mode: not supported (not persisted); sandbox: unknown | `session/set_mode plan` accepted (`current_mode_update`, `config_option_update`); after process restart + `session/load`, `currentModeId` is `default`. After load, `default` still asked for every command. `--sandbox` is a per-process flag with no readback in any response seen. `acp` has no `--conversation` flag. |
| 7 | Read-only auth status | logged-in: via exit code only (unproven, logged out untested); identity: not supported | No ACP status method advertised (only `auth.logout`). `agy usage --json`: exit 0, `status: SUCCESS`, `num_turns: 0`, `total_tokens: 0`, empty `conversation_id`, creates no conversation, no email in output. Logged-out behaviour not tested (needs logout). Whether it contacts the server: unknown (it returns quota buckets, so likely). |
| 8 | Transcript files | supported | Relative to the app-data root: `conversations/<id>.db` (SQLite: `trajectory_meta(trajectory_id, cascade_id, trajectory_type, source)`, `steps(idx, step_type, status, has_subtrajectory, metadata, error_details, permissions, task_details, render_info, step_payload, step_format)`, plus metadata tables); `brain/<id>/.system_generated/logs/transcript.jsonl`, `transcript_full.jsonl` and `chunks/transcript{,_full}/00000000.jsonl`. Row keys: `step_index`, `type`, `source`, `status`, `created_at`, `content`, `thinking`, `tool_calls`, `model`, token counts. `type`: `USER_INPUT`, `PLANNER_RESPONSE`, `GENERIC`, `SYSTEM_MESSAGE`; `source`: `USER_EXPLICIT`, `MODEL`, `SYSTEM`; `status`: `DONE`, `CANCELED`, `RUNNING`. No conversation id inside rows (identity is the directory). Newline-terminated, appends only (earlier bytes unchanged across loads and turns). Also `brain/<id>/.system_generated/messages/*.json`, `steps/<n>/output.txt`, `annotations/<id>.pbtxt`, one row in `conversation_summaries.db`; no `history.jsonl` row for the ACP session. |
| 9 | Resume; second writer | resume: supported; writer lock: not supported | `session/load` replays history (`user_message_chunk`, `agent_message_chunk`, `tool_call`, …) and adds no turn (22 rows / 22 DB steps before and after). `session/resume` returns the same result shape without replay; `session/close` OK. A second process loaded the same conversation with no error. Writer B ran a turn, then writer A (which had not seen it) ran one: both used `step_index` 22–24; the JSONL keeps both (duplicated indexes), the DB keeps only A's, and a later load replays only A's. B's turn is silently lost from history. `agy --conversation` (print-mode resume) not tested. |
| 10 | Inbox read under restriction | supported, per call | Approving exactly `agent-session message inbox --help` ran it (`completed`, `rawOutput` keys `exit_code`, `output`). The identical command again asked for permission again. No "always allow" option offered over ACP. |

## Gate summary

The design's "Capability inventory gates" table has five gates. The
observation rows map to them as follows; unobserved parts stay unknown.

| Design gate | Rows | Gate state |
| --- | --- | --- |
| 1. ACP spans turns, returns a bindable identity, and preserves an enforceable restricted profile across launch and resume; determine the read-only auth-status surface | 2, 3, 6, 7 | Unresolved: bindable identity and turn span observed (rows 2, 3); mode not persisted and sandbox unknown (row 6); logged-in detection via exit code only and identity not supported (row 7). |
| 2. Attributable input evidence and a correlated terminal outcome, including on cancellation; full idle proof | 3, 4, 5 | Partially observed: updates carry the session id but no turn or message id, and a denied permission ends the turn like success by stop reason (row 3); cancellation supported (row 4); idle unknown beyond the prompt response (row 5). |
| 3. A woken recipient can invoke the authorized inbox reader under restricted policy | 10 | Supported, per call: each invocation needs a fresh approval; no persistent allow over ACP (row 10). |
| 4. The documented transcript file persists, with row types, identity and offset behavior across append, partial write and compaction | 8 | Partially observed: append-only persistence, row types, identity and offset behavior observed (row 8); partial write and compaction unobserved. |
| 5. ACP advertises load and resumes the same persisted conversation selected by `--conversation`, using a stable ID or verified mapping; prior-writer detection | 9 | Partially observed: ACP load and resume observed with a stable session id (row 9); `--conversation` selection untested; prior-writer detection is not available because the writer lock is not supported. |

Row 1 (version, help) is background and maps to no gate.

## Design-affecting findings

1. Two writers are not refused and one turn is lost (row 9). The provider
   must enforce a single writer per conversation itself.
2. A denied permission ends the turn with `stopReason: end_turn` and no agent
   message, so the stop reason alone does not distinguish it from success
   (row 3).
3. `agy conversations clean <id>` leaves the transcripts behind under
   `brain/<id>/` (see Cleanup).
4. Mode does not survive a process restart (row 6).

## Cleanup

`agy conversations clean --dry-run <id>` matched exactly the one test
conversation; `--yes` removed it, but `brain/<id>/` (all JSONL transcripts
and messages) remained and was removed by hand. No summary row, scratch files
or `agy` process left; the scratch dir was not added to trusted workspaces.
