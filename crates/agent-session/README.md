# agent-session

`agent-session` starts and manages tmux-backed Codex, Claude Code and
Antigravity CLI sessions for mobile handoff workflows. It is designed for personal automation
such as a mobile control plane: a service can create the
session with a full prompt, then return a short tmux attach command for the
user to continue from a mobile terminal, glance at the pane, or steer it with
keystrokes.

## Package vs binary name

| Field        | Value                |
| ------------ | -------------------- |
| Package name | `nils-agent-session` |
| Binary name  | `agent-session`      |

## Runtime requirements

Tmux-backed sessions require **tmux 3.4 or newer**. Install with
`brew install tmux` or upgrade with `brew upgrade tmux`, then check `tmux -V`.
On other package managers, install a version meeting that minimum; if the
available package is older, follow the
[upstream installation guide](https://github.com/tmux/tmux/wiki/Installing).
Select a different executable with `--tmux-bin` or `AGENT_SESSION_TMUX_BIN`,
and verify its `-V` output too. See the workspace
[dependency inventory](../../BINARY_DEPENDENCIES.md) for other prerequisites.

The CLI ignores the calling shell's `TMUX` so that starting, inspecting,
attaching to and stopping a session use the same server. If you set
`TMUX_TMPDIR`, use the same directory for all of these commands.

The supported floor is 3.4, based on the bounded Linux probe below, rerun on
2026-10-24 using the [upstream 3.4 release](https://github.com/tmux/tmux/releases/tag/3.4).
This establishes a tested support baseline, not the earliest tmux that might
work. Earlier versions are unverified and unsupported; version differences
alone do not establish shell injection or another incompatibility.

The probe used a private socket with `-S <socket> -f /dev/null`, ten-second
command deadlines and five-second observation limits; it killed only that
server afterward. Every tmux invocation used a direct subprocess argv array.

| Command shape | Observed on tmux 3.4 |
| --- | --- |
| `new-session -d -P -F <identity> -s <session> -c <cwd> <executable> <args...>` | Receiver got semicolons, command substitutions, backticks and newlines as literal arguments; session, pane and PID identity fields were returned. No canary executed. |
| Single-string `new-session` shell-command positive control | The harmless canary file was created, proving the probe could observe execution. This is distinct from the multi-argument launch above. |
| `load-buffer -b <name> <file>` | Semicolons in the buffer name and file path stayed literal; reading the loaded buffer returned the original payload bytes. |
| `paste-buffer -b <name> -d -t <pane>` | A raw terminal receiver got the payload with tmux's normal LF-to-CR conversion; shell-like payload text was not executed, and the named buffer was deleted. |
| Raw-paste `paste-buffer -S ...` compatibility path | 3.4 rejected the unknown `-S` flag; retrying without it succeeded, matching the existing pre-3.7 fallback. |

These probes cover startup and prompt transport argv behavior, not every
provider flow or platform. No code change was needed for the tested minimum.

## Live tmux probes

From the repository root, use the probe helper for a disposable server.

```bash
python3 -I crates/agent-session/scripts/tmux_probe.py new-session -d ';' list-sessions
python3 -I crates/agent-session/scripts/test_tmux_probe.py -v
```

Pass tmux subcommands directly. For multiple calls on one server, import
`TmuxProbe` from `tmux_probe` in the scripts directory and use
`with TmuxProbe() as probe:` followed by `probe.run(["new-session", "-d"])`
and `probe.run(["list-sessions"])`. The helper clears inherited tmux routing,
selects a fresh absolute socket with `-S` and reaps its own foreground server
on context exit, including when a command fails. It accepts trusted tmux
commands, which can execute arbitrary shell code. Use the helper for cleanup
instead of issuing a separate server shutdown. Setting `TMUX_TMPDIR` alone
can leave a client connected to the server in `TMUX`.

## Quick start

Each group below lists common commands and links the document that owns their
behavior. Run `agent-session <command> --help` for every flag.

### Start and observe sessions

```bash
agent-session start --agent codex --cwd ~/Project/foo --prompt-file prompt.md
agent-session start --agent agy --cwd "$WORKTREE" --prompt-file prompt.md
agent-session start --agent claude --issue sympoies/nils-cli#2032   # child of this session; inherits its program
agent-session list
agent-session board --state live --since 3d --format json   # who else is working (session board v1)
agent-session glance <id> --tail 40
agent-session previews <id> --format json   # last_prompt and History START/LATEST rows, read locally
agent-session refresh <id> --format json   # re-read model, effort and title on demand
agent-session title set <id> "Review the parser" --if-revision 0 --format json
agent-session title auto <id> --if-revision 1 --format json
agent-session command <id>
agent-session context-usage <id> --format json   # read current context tokens without refreshing the session
agent-session attach <id>
agent-session logs <id>
agent-session tmp sweep --format json   # reclaim per-session TMPDIR dirs (24 h grace)
agent-session completion zsh
```

Antigravity sessions use a read-only pane and launch with full access, like
the Claude and Codex providers: unattended commands, worktree edits, and
delivery. A direct start and Console creation launch the same mode. It
requires an owner-controlled agy 1.5.32 or newer installation outside Git
checkouts, `acp --stdio` support, and a verified Git worktree. The detected
version is recorded as `agy_acp_version` and reported by `GET /sessions` as
`capabilities.agy_version`; `capabilities.agy_create_refusal.code` gives the
refusal reason when creation is unavailable. The reviewed agy settings admit
`"toolPermission": "always-proceed"`. By default the launch uses the caller's
agy home. The session checks that `useG1Credits` is false or absent before
launch and each prompt.

The session record carries `agy_acp_credits: "disabled"`. Use
`start --agent agy --model ID` locally or with `--via-console` to select an ID from
the launch host's `agy models` listing. It overrides `AGENT_SESSION_AGY_MODEL`.
An exact-ID resume takes no `--model`; it keeps the model the most recent of its
sources ran under, and `--env AGENT_SESSION_AGY_MODEL=ID` overrides that inherited
choice. A resume no source recorded a model for reports `model_source: "unknown"`,
and one whose inherited model the host no longer lists refuses with
`agy-model-unavailable`.
[Provider permission scopes](docs/specs/agy-provider-design.md#provider-permission-scopes).

Select a saved nickname with `start --agent agy --account NICKNAME` locally
or through `--via-console`. The destination checks usage in the isolated home
before starting ACP and refuses exhausted or unverified usage. It looks for the home
at `$AGENT_SESSION_AGY_ACCOUNT_ROOT/NICKNAME`. Install that home with
`agy-cli auth remote pull --ssh HOST --name NICKNAME --access-only --into ROOT`.
The nickname must match exactly. The home must be distinct from the caller's
home and hold an unexpired access-only login in an owner-private regular file.
The agy 1.6.4 session marker selects the unified file. Without it, agy
opens the original file. Only the selected file can authorize a launch or renewal.
The session keeps the nickname on relaunch and refuses to start if the binding
is unusable. Other sessions keep their accounts, and credits stay disabled.

Lineage and program/issue references are defined in
[Session lineage and work v2](docs/specs/session-lineage-work-v2.md); the
cross-host board is defined in [Session board v1](docs/specs/session-board-v1.md).

### Drive a live session

```bash
agent-session send <id> --text yes --key enter
agent-session send <id> --text-stdin --key enter --require-idle \
  --require-empty-composer --expect-runtime <launch-id> --idempotency-key <key>
agent-session notice <id> --kind schedule.pulse --source scheduler \
  --summary "Check the scheduled task" --body-file notice.txt --idempotency-key <key>
agent-session notice-batch <id> --items-stdin --idempotency-key <key> < items.json
agent-session --state-dir <state-directory> notice-store audit --format json
agent-session send <id> --key c-c
agent-session send <id> --key down --key enter   # terminal questions; not Claude approvals
agent-session send <id> --text "custom answer" --allow-blocked
agent-session permission list <id> --format json
agent-session permission answer <id> --request-id <uuid> --call-id <projected-call-id> --decision allow
agent-session clear <id> --expect-idle --format json
agent-session clear <id> --wait-idle 30 --initial-prompt-file prompt.md --format json
agent-session rebind <id> --format json
agent-session resume <id>
agent-session restart <id> --format json   # relaunch onto the installed provider
agent-session auto-resume <id> --enable --policy wait_for_reset
agent-session auto-resume <id> --format json
agent-session auto-resume <id> --disable
agent-session account show <id> --format json
agent-session account switch <id> --account <nickname> --format json
agent-session delete <id>
```

When acting on a prior inspection, pass the session's `session_incarnation`
from `agent-session list --format json` to `resume` or `restart` with
`--expected-incarnation <id>`. A stale ID leaves the replacement untouched.

[Session lifecycle operations](docs/runbooks/session-lifecycle.md) covers
prompt submission outcomes, blocked input, clear and rebind, resume, restart,
verified deletion, startup logs, retained session records, account switching, model
settings, and secret safety. [Send v1](docs/specs/send-v1.md) defines guarded
continuation admission and its observation limits.
To bind a send to a workflow assignment, the workflow sets a value with
`agent-session metadata set-label <id> assignment=<value>`. Callers then use
`--expect-label assignment=<value>` with `send` or `message send`, including a
federated `--to-machine` destination. See the
[workflow label precondition](docs/specs/send-v1.md#workflow-label-precondition).

With the [notice writer rollout gate](docs/specs/session-notices-v1.md#rollout-and-remaining-work)
enabled, `notice --summary` adds the shared kind label and a one-line summary
before the exact detail body. Summaries require 1..70 Unicode scalar values and
non-whitespace text; controls, line separators and longer summaries are refused.
An empty detail file is permitted with a valid summary.

The local auto-resume command controls daemon-owned recovery for supported
runtimes without a serve token. See [Serve API v1](docs/specs/serve-api-v1.md)
for policy requirements, supported runtimes, and retry backoff.

### Coordinate work and exchange mail

```bash
agent-session work set <id> --issue sympoies/nils-cli#2040 --if-revision 1
agent-session lineage set-parent <child> --parent <successor> --if-revision 0  # hand a child to a successor
agent-session lineage migrate --dry-run --format json # report the v1 -> v2 lineage conversion
agent-session lineage migrate --format json           # back up, then convert v1 lineage records
agent-session work-context status --format json
agent-session work-context set --tier issue --issue 123 --summary "Implement the tracked fix"
agent-session work-context advise --format json
agent-session work-context acknowledge --for 30m
agent-session work-context clear
agent-session readiness --format json
agent-session message inbox --session <id> --category progress --category handoff
agent-session message forward --session <id> --message <message-id> --if-revision 1 --to <destination> --category progress --idempotency-key forward-001
agent-session message audit --older-than 300 --format json
agent-session message transfer --from <stopped> --from-incarnation <inc> --to <successor> --to-incarnation <inc> # preview; add --apply
```

Coordination is advisory by default and does not grant or revoke user
authorization, repository permission, provider consent, or workflow authority.
Only a launch with `--coordination-mode enforce` turns claims, admission, and
physical checkout leases into mutation requirements. See [Work coordination](docs/runbooks/work-coordination.md)
and [Session coordination v1](docs/specs/session-coordination-v1.md).

`readiness` authenticates the current managed runtime and verifies its exact
runtime-issued checkpoint file. It does not acquire a claim or authorize
mutations; see
[managed-session readiness](docs/specs/session-coordination-v1.md#managed-session-readiness).
`message transfer` is an operator command that moves a stopped session's unread
mail to its successor, on the same machine or, with `--to-machine`, through
federation; see
[transfer from a stopped session](docs/specs/coordination-mailbox-v1.md#transfer-from-a-stopped-session).
The proposed [domain handover contract](docs/specs/domain-handover-v1.md)
defines the managed coordinator forms of transfer and parent change.
`message audit` reads mailbox metadata without message bodies; see the
[mail audit contract](docs/specs/mail-audit-v1.md).

### Turn state and public metadata

```bash
agent-session activity status <id> --format json
agent-session activity doctor --format json
agent-session activity setup --agent codex --dry-run
agent-session activity setup --agent codex --repair --dry-run
agent-session activity setup --agent codex --repair --expected-preview-digest sha256:<reviewed-plan-digest>
agent-session metadata attach <id> --request-file metadata.json --if-revision 0 --idempotency-key attach-001 --format json
agent-session metadata show <id> --label acceptance.synthetic --format json
```

`activity doctor` also checks running local sessions for removed helper binaries
using their recorded tmux `AGENT_SESSION_BIN` value. Text output names each
session and missing path; JSON adds `missing_pinned_binaries`, an array of
`session_id`, `binary_path`, and `code` (`pinned-agent-session-binary-missing`).
The array is empty when no missing paths are observed. Stopped sessions,
unavailable environment values, and filesystem lookup errors are excluded;
this is a best-effort diagnostic. `--agent` also filters these session findings.
Restart an affected session to bind the installed helper.

Provider hooks project metadata-only lifecycle events into a private,
runtime-bound activity snapshot. Provider registration is owned by
`agent-hook`, which renders the session binary name fixed at build time;
`activity setup` is a compatibility forwarder that runs the `agent-hook` beside
its own executable, so both writers agree, unless `AGENT_SESSION_BIN` pins
another. See the
[turn-state contract](docs/turn-state-contract.md).
`metadata attach` binds one bounded, revision-fenced public label; see
[Session public metadata v1](docs/specs/session-public-metadata-v1.md).

### Conversation archive

Live capture writes the prompts and final answers of managed sessions to the
[conversation archive](../agent-memory/README.md). It stores only sessions whose
role is on the [list of roles](../agent-memory/docs/specs/conversation-archive-v1.md#roles),
which is empty by default. Five commands maintain the archive on the host that
runs them:

```bash
agent-session archive import --since 2026-12-01 --dry-run
agent-session archive import --since 2026-12-01 --format json
agent-session archive reconcile --format json
agent-session archive reconcile --session <session-id> --format json
agent-session archive remove-batch <batch-id>
agent-session archive remove --role <role> --session <session-id>
agent-session archive close-month --format json
```

`archive import` adds the turns that live capture missed. It reads the Claude,
Codex and agy transcripts in the default provider directories and in those that
the session records name. It never changes a provider file.

- The role and the session id come from the session record that owns the
  conversation, including one that a clear replaced. For a deleted session they
  come from the history entry that names the exact conversation. A session whose
  role is not on the list is skipped and not counted. One without a role is
  skipped too, and `without_role` counts it. A transcript with no owner is
  counted as unowned and skipped. So is one with owners in different roles or
  with several history entries, which `conflicting_transcripts` also counts.
- `--since` is an inclusive UTC date. `--dry-run` counts rows and writes nothing.
- The result counts rows as `written`, `skipped` (already in the archive) and
  `unowned` for each role, harness and month. `unowned` includes the prompts of
  Claude Code versions of which no row is stored. `unowned_transcripts` counts
  files by conversation. The [source switches](../agent-memory/docs/specs/conversation-archive-v1.md#switches)
  apply, and rows of a disabled source are not counted.
- `without_role` counts the transcripts and prompts of sessions whose record or
  history entry has no role, in total and in `counts` by harness and month.
  Nothing of them is stored. Such a session can be one that should be in the
  archive, so read this count before an import. `old_version_prompts` counts
  prompts of Claude Code versions before 2.1.250, which would not be stored with
  a role either. A transcript counts in each month in which it has a turn, and
  once in the total.
- `answers_without_prompt` counts answers whose turn has no prompt. A command
  causes a few of them; many can mean that a provider changed its transcript
  format.
- `unattributed` counts copied rows whose original session is unknown, and those
  that a fork copied.
- `claude` has the counts for each range of Claude Code versions, because older
  versions do not mark the rows that a fork copies. A transcript belongs to the
  range of its oldest row. Only sessions of archived roles count:
  - `prompts` counts the prompts that are written or already in the archive.
  - `skipped_prompts` counts the others by reason, in the whole transcript and
    also before `--since`. The
    [spec](../agent-memory/docs/specs/conversation-archive-v1.md#copied-rows-after-a-resume-or-fork)
    explains each reason. No turn of a version before 2.1.250 is stored.
- `same_text_same_time` and `same_text_other_time` count prompts and answers
  that are not stored, because a session of another role has the same text. They
  can be an unknown kind of copy, or a coincidence such as "yes". Read the counts
  of a dry run first. `--include-repeated-text` then also stores those with
  another time. Those with the same time have no option.
- `missing_before_since` counts the rows from before `--since` that the archive
  does not have. A later reconcile run would store them, so choose an earlier
  date until this is 0.
- Codex rollouts are read from `sessions/` and, for archived threads, from
  `archived_sessions/`. A rollout that exists only as a compressed `*.jsonl.zst`
  file is not read. `compressed_rollouts` counts these files on the host, and
  [#5126](https://github.com/sympoies/nils-cli/issues/5126) tracks them.
- A repeat writes only what is missing, so the command is safe during live
  capture. If a session record, a transcript or a month cannot be read or
  written, the rest is still imported and the command exits 1 with
  `archive-import-incomplete`. The error details hold the counts and `failures`.

Store the old turns of a host in this order:

1. Install the version and set `roles`. Leave `reconcile_minutes` unset.
2. Run `archive import --dry-run` with an early date, and read the counts.
3. When the counts are approved, run the same import without `--dry-run`, and
   check the result.
4. Set `reconcile_minutes = 15`.

`archive remove-batch` removes the rows that one import or reconcile run added.
The result of that run has the id as `batch`, and so has each of its rows.

- Without `--execute` it changes nothing and prints the number of rows for each
  role and month.
- It never removes a row of another batch or one without a batch, such as those
  of live capture.
- If a month fails, the others are done, and the command exits 1 with
  `archive-remove-batch-incomplete`. Run it again to finish. An id without any
  row on this host exits 1 with `archive-batch-not-found`.
- Read the [three effects](../agent-memory/docs/specs/conversation-archive-v1.md#batches)
  of a removal first: the central copy keeps the rows, reconcile can add them
  again, and the removed row can be the only copy.

`archive remove` removes the rows of sessions, or of a speaker, under one role.
Live capture, import and reconcile do not store them again.

```bash
agent-session archive remove --role <role> --session <id> --session <id>
agent-session archive remove --role <role> --speaker <who> --execute
```

- Without `--execute` it changes nothing and prints the number of rows.
- `--session` also keeps out the later rows of the session. A session without
  rows is accepted, because its rows can still arrive. `related_sessions` names
  the other sessions that ran one of its conversations. Their rows stay.
- `--speaker` matches only messages that state a sender, and the answers to them.
  A typed prompt and an imported one state none. `prompts_without_speaker` counts
  them.
- `copies` lists what the command covers and what it does not, such as the other
  hosts, the central copy, backups and provider transcripts.
- If a month or the spool fails, the others are done, and the command exits 1 with
  `archive-remove-incomplete`. Run it again to finish. With
  `archive-remove-failed` no row was removed.
- `removed` in the result of an import or reconcile run counts the rows that it
  held back.
- Read the [removal rules](../agent-memory/docs/specs/conversation-archive-v1.md#removal)
  first.

`archive reconcile` stores what live capture could not store. It first moves
all spooled rows into the archive, and then adds missing turns from the
transcripts by the same rules as import. It has no date limit, so the first run
also adds older turns of every session on the host. Do not run it on a host
before the `archive import` of that host is approved and done.

- The periodic run is off by default. Set
  [`reconcile_minutes`](../agent-memory/docs/specs/conversation-archive-v1.md#switches)
  to `15`, for example, and `agent-session serve` runs it at start and then every
  15 minutes. The daemon log has one line for each run, with counts and codes
  only. Without `serve`, schedule the command yourself.
- The last turn of a running session is added when it has its answer. If the
  session stopped before that, the last text is stored with `incomplete: true`.
- `--session` reads only the transcripts of the conversations that one session
  ran, also one that it resumed from another session. The turns of such a
  conversation belong to the first session. An id that is not known exits 65
  with `session-not-found`.
- `--changed` skips transcripts that have not changed since the last run with
  this option, which `unchanged` counts. The daemon uses it. The other counts,
  such as `without_role`, are only about the transcripts that the run reads.
- `--changed` always reads two transcripts that hold the same rows without a
  mark, so that these rows stay unstored. `--session` does not read the other
  transcript and stores such rows.
- A text of two roles stays held back in every run, once a run without
  `--session` has read both conversations.
- Only one run is active on a host. Another one waits for `--wait` seconds
  (default 0) and then exits 1 with `archive-reconcile-busy`. It is safe to stop
  a run: the next one completes it.
- `spool` counts the rows that were stored and those that were kept, because
  they are for a disabled source, changed meanwhile or cannot be read. Failures
  are reported as for import, with `archive-reconcile-incomplete`.
- Rows for a closed month need `zstd` in the `PATH` of the daemon.

The same run, for one session, comes before these changes of a session whose role
is on the list: delete, archive, clear, account switch and `resume-move stop`,
from the CLI and from `serve`. It is off unless `reconcile_minutes` is above 0,
because it also stores the old turns of the session.

- The change waits for the run at most five seconds and then continues in any
  case. A client of `serve` needs a timeout that allows this.
- To see whether a run failed, read the
  [lifecycle journal](docs/runbooks/lifecycle-journal.md) with
  `agent-session logs --lifecycle <session-id>`, also after a delete. The
  `archive-reconcile` record has `archive-reconcile-failed` or
  `archive-reconcile-timed-out` when the run did not complete. The command, or
  the daemon log, has a warning with the same code. Run
  `agent-session archive reconcile` to see what failed.
- A delete keeps a private note in `archive-reconcile/deleted/` below the state
  directory, also while `reconcile_minutes` is 0: the role, the session id and
  the names of the conversations, but no message text. With it, a later import or
  reconcile run still finds the owner of the transcripts. The
  first run that stores everything removes the note. After 30 days a run removes
  it in any case and reports a failure. While `reconcile_minutes` is 0,
  `agent-session serve` removes such old notes at start and once a day, and its
  log has `archive-delete-note-expired` with their number.
- A queued account switch and a delete by cleanup or maintenance have no run of
  their own. The periodic run stores their turns.

`archive close-month` compresses each month of this host that ended at least
seven days ago. It removes the original only after the compressed file is
verified. Otherwise it keeps the original and exits 1 with
`archive-close-failed`. It requires `zstd`.

### Serve the control plane

```bash
read -r -s AGENT_SESSION_SERVE_TOKEN
printf '%s' "$AGENT_SESSION_SERVE_TOKEN" | \
  agent-session serve --bind 127.0.0.1:8781 --token-stdin
unset AGENT_SESSION_SERVE_TOKEN
```

Bind to loopback, pass the token on stdin, keep the shell variable unexported,
and expose an authenticated edge rather than the raw port. See
[Serve daemon operations](docs/runbooks/serve-daemon.md) and
[Serve API v1](docs/specs/serve-api-v1.md).

## Output contract

Use `agent-session lifecycle-decide --batch-stdin --format json` to preview
one or more operations without touching session state. The
[v1 contract](docs/specs/lifecycle-decisions-v1.md) includes a replayable
request and response. Writers must independently verify every operation.

Human-readable text is the default. JSON is opt-in with `--format json` on
command subcommands. JSON output uses the workspace envelope:
`schema_version`, `ok`, `data`, optional `warnings`, and `error` on failure.

For [restart](docs/runbooks/session-lifecycle.md#restart-onto-the-installed-provider)
on Linux, `error.code` is `restart-detached-processes` when detached helpers
block the stop. `error.details` contains `id` and `blockers`, an array of
objects with numeric `pid` and string `command` (executable basename or
`unknown command`). An incomplete scan, unverified pane or interrupted
termination returns `restart-boundary-unverified` with `id` and no blocker
list. Both refusals occur before exit and carry no restart receipt.

Recipient notification policy is configured by the destination operator; see
[the coordination contract](docs/specs/session-coordination-v1.md#recipient-notification-policy)
for compatible defaults, suppression metadata, and digest reads.

## Library tests

Nextest is the supported runner for this crate's library tests. It gives each
test its own process and environment. Several fixtures change process-wide
configuration or start synthetic runtimes using workspace binaries.

From the workspace root, build the helper binaries before running the suite:

```bash
cargo build --locked -p nils-agent-session -p nils-agent-hook --bins
cargo nextest run --locked -p nils-agent-session --lib
```

Plain `cargo test -p nils-agent-session --lib` exits before running any tests.
Install `cargo-nextest` for workspace checks that include this crate.

## Documentation map

| Need | Document |
| --- | --- |
| Drive one session: input, clear, resume, delete, accounts, launch switches, secrets | [Session lifecycle operations](docs/runbooks/session-lifecycle.md) |
| Collision awareness and work permissions | [Work coordination](docs/runbooks/work-coordination.md) |
| Deploy and operate the HTTP/WebSocket daemon | [Serve daemon operations](docs/runbooks/serve-daemon.md) |
| Investigate a lifecycle incident | [Lifecycle incident evidence](docs/runbooks/lifecycle-journal.md) |
| HTTP and WebSocket endpoints | [Serve API v1](docs/specs/serve-api-v1.md) |
| Turn phases, provider hooks, activity events | [Turn-state contract](docs/turn-state-contract.md), [Activity stream v1](docs/specs/activity-stream-v1.md) |
| Coordination schemas and failure codes | [Session coordination v1](docs/specs/session-coordination-v1.md) |
| Every crate document by purpose | [agent-session documentation](docs/README.md) |

The canonical agent-facing policy, including how an agent responds to overlap
advice, lives in agent-runtime-kit's
[`session-coordination.md`](https://github.com/sympoies/agent-runtime-kit/blob/main/core/policies/session-coordination.md).
This README and the crate documents define CLI and operator semantics only.
