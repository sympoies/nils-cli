# Antigravity CLI provider design

This is phase 1 of [#4365](https://github.com/sympoies/nils-cli/issues/4365).
The target is a managed `agent-session start --agent agy` session with the
existing send, mailbox wake, activity, conversation, and resume interfaces.
The launch slice adds `agy` to the existing provider selector.
[Start arguments](../../src/cli.rs).

## Control surface

Use ACP for provider control and a managed tmux pane for the operator view.
A bridge owned by `agent-session` runs in that pane and spawns one long-lived
`agy acp` child. The bridge owns its JSON-RPC stdio, writes bounded metadata
summaries of turns to the pane, and listens on a private local control socket.
Send, wake, and interrupt go through that socket. The optional initial prompt
uses the same path after readiness. Keep the agy conversation ID in the
existing provider resume binding, separate from the managed session ID.

The help-only probe used agy 1.5.22 with an isolated home. Root help exposes
interactive start, exact-ID resume via `--conversation`, and multi-turn
NDJSON input in print mode. ACP help exposes stdio and `--sandbox`.
Conversation help exposes `list`, `clean`, and `compact`, with size and age
sorting and a limit on `list`. These commands establish the available
surfaces. The capability inventory must verify their behavior for managed
sessions using the documented interfaces.
[CLI command reference](https://antigravity.google/docs/cli/reference),
[ACP guide](https://antigravity.google/docs/cli/acp).

ACP is preferred for request correlation, a structured permission channel,
and cancellation in the [protocol](https://agentclientprotocol.com/protocol/v1/prompt-turn).
Direct interactive tmux would depend on version-specific composer, approval,
and output parsing. Print-mode stream-json is the design fallback if agy
fails a required ACP gate. Its documented init, step and result records
could supply identity, progress and completion. Before selecting it, verify
equivalent restricted policy, input confirmation, cancellation, full idle and
exact-ID resume. Its permission policy can soft-deny tools while reporting
run success. Any fallback is a separate design decision before launch.
A failed or uncertain live ACP attempt remains bound to its original
transport and receipt. [Headless mode](https://antigravity.google/docs/cli/headless).

### Process ownership and recovery

Reuse [managed tmux launch](../../src/startup.rs), runtime incarnation and
generation, verified stop/restart/delete, and the
[single-writer rule](session-runtime-v1.md#single-writer-rule). The bridge
holds the conversation lease and records child identity for process-tree
verification. It accepts control only in the current runtime, workspace,
provider profile and conversation binding. Publish the verified bridge
ownership before releasing the launch gate. The bridge outlives a serve
restart. Reuse the lifecycle and local-control patterns of the
[Codex controller](../../src/codex_app_server.rs) where the evidence fits.

Create a per-runtime Unix socket with mode `0600` in the existing `0700`
private runtime state directory. The managed session owner's effective UID
owns both. Verify socket ownership on reconnect and require the
OS-authenticated peer UID to match the owner on every accepted connection.
Refuse control if peer credentials cannot be verified.

The socket accepts typed send, wake and interrupt operations. For each
request, enforce the existing authorization and input fence against the
current launch generation and bound provider conversation before dispatch.
Send and wake must match their exact admitted attempt claim, and wake must
also match the recipient incarnation and mailbox generation. Guarded input
rechecks idle, attention and outstanding input inside the dispatch fence.
Interrupt verifies the authorized operator request and the exact active turn
inside that fence. The bridge only dispatches protocol operations after
those checks. [Send contract](send-v1.md),
[Mailbox notification contract](coordination-mailbox-v1.md#notification-ownership).

| Situation | Required behavior |
| --- | --- |
| Startup or provider death | Readiness requires the ACP version, exact provider identity, restricted policy, and initial idle evidence. Child exit, EOF, or a malformed handshake fences further input and invalidates idle. Record the exit category and preserve any unresolved send receipt. |
| Hung turn | Time-bound the client request and preserve an uncertain receipt after a possibly effective write. Keep admission closed. The interrupt path can cancel the exact turn. A missing terminal response leaves the outcome unknown and routes recovery through verified stop or restart. |
| Serve restart | Reconnect to the live bridge after verifying its socket, runtime generation, and conversation. Reconcile the current frontier and outstanding receipt before authorizing input. An uncertain or replaced bridge cannot authorize replay or a second writer. |
| Orphan cleanup | The child stays inside the recorded runtime ownership boundary. Bridge exit closes ACP and requests child termination. Reuse verified runtime teardown to reap remaining descendants and remove the bound socket. Missing stop proof blocks another writer even if the pane has vanished. |
| Backpressure | Bound frames, queues, deadlines, and retained state. Refuse new input before writing to ACP when the control queue is full. Drain provider output independently of pane viewers. Drop optional display summaries with a count, and fence the runtime if required control evidence overflows or becomes unreadable. |

### Console session surfaces

Expose server-derived `terminal: "attachable"` and
`terminal_input: "read_only"` on agy session summaries and detail. The
existing authorized attach route streams the live bridge pane. Console can
display it and hide the keyboard controls. The pane displays bounded turn
state, outcome, and denial categories. Conversation content goes through the
authorized history view and submissions use guarded send.

Terminal writes, including keys and pasted text on the attach connection,
refuse with stable code `session-terminal-input-read-only`. The attach
connection returns an `agent-session.attach.event.v1` error control frame and
keeps the output stream open. Terminal-only send operations return the same
code in the standard envelope, with HTTP 409 on HTTP requests. Provider slash
commands that cannot be sent as prompts use `send-native-command-unsupported`.
The bridge discards local pane input without echo or forwarding to ACP.
`SendResult.tmux_session` names the real managed pane's tmux session.
[Serve terminal transport](serve-terminal-v1.md#terminal-input-and-attach).

## Provider permission scopes

| Provider and launch scope | Commands, edits, and delivery | Configuration loaded at launch |
| --- | --- | --- |
| Codex | The selected Codex configuration and launch arguments set its sandbox and approval policy. The provider uses the managed app-server when configured. | Native Codex configuration and managed app-server integration. |
| Claude | The selected Claude configuration and launch arguments set its permission mode and tool approvals. | Native Claude configuration and the managed notice plugin when configured. |
| agy restricted | The ACP bridge runs `acp --sandbox` and grants scoped command and file approvals. It verifies plan mode when available and uses verified default mode as its fallback. | Reviewed agy settings and instruction-only workspace customization. Executable customizations and credential overrides are refused. |
| agy autonomous | Explicit direct start runs `acp --stdio` and confirms default mode. The bridge selects a single verified `allow_once` for understood commands and scoped file requests during the bound conversation's active turn, after a private audit write. | The same customization and credential checks as restricted. The reviewed tool permission values also include `always-proceed`. |

Codex and Claude permissions depend on their native configuration. Autonomous
agy's shell commands run with the launching OS account's access, which
lets tools reach their normal signing and network services. Direct ACP file
approvals still require every referenced path to resolve inside the worktree
or the verified private session temp directory. Native agy settings can
decide a tool call before ACP sends a request. Git hooks, signing, forge
authorization and branch protection govern delivery.
[Antigravity ACP permissions and flags](https://antigravity.google/docs/ide/extensions/acp/#permissions).

`agent-session start --agent agy --agy-profile autonomous` requires
agy 1.5.32 or newer and a verified Git worktree whose root does not contain
the provider home. Before probing the version and `--stdio` flag, the launcher
verifies that the executable is an owner-controlled installation outside Git
checkouts. The bridge rechecks the pinned executable identity before spawn. Omission or explicit
`--agy-profile restricted` selects restricted. The selector is for local
agy starts. Console starts retain the restricted scope. Managed resume
loads the recorded conversation and reapplies the recorded profile, and
guarded sends and interrupts bind to both the launch generation and profile.

Both profiles start with empty ACP client capabilities. Restricted sessions
can receive the [delivery tool](#managed-delivery-tool) through `mcpServers`.
The child environment contains the canonical `HOME`, `PATH`, and validated
public launch switches such as `FORGE_IDENTITY_PRINCIPAL`. Both admit only an
empty `permissions.allow` and reject credential configuration keys. A
permission request during ACP setup is always rejected. Autonomous approval
uses the turn active when the bridge starts receiving the frame. A request
received while idle or during an earlier turn is refused. Shell requests
with an explicit working directory must resolve inside the verified
worktree or the session's private temp directory. The private approval audit
holds bounded decision categories and digests, with provider stderr discarded.

## Restricted launch and guarded input

The restricted profile is not pinned to an agy version (#4815): agy updates itself, and
each launch checks behavior instead. The profile id is `agy-restricted`. The
launcher requires a runnable executable (`agy-restricted-policy-unverified`)
whose `acp --help` lists `--sandbox` (`agy-restricted-flags-unverified`), then
runs the ACP handshake and models listing checks below. The reported version is
recorded as `agy_acp_version` and is informational only.

The launch uses fixed
`acp --sandbox` arguments in the
canonical caller cwd and the provider's default home directories. The launcher's
`HOME` selects the provider home. The launcher canonicalizes and verifies that
directory and pins it for the bridge and its child. The launcher admits a
models-listed `AGENT_SESSION_AGY_MODEL`; the bridge reapplies and verifies the
mode and selects the model, requiring a confirmed family echo. The pane reports the
verified mode. A mode change in either ACP update shape fences bridge control.
It selects the provider's `reject_once` option on permission requests, except for the scoped approvals below, and supplies no client filesystem,
terminal or MCP capabilities. The sandbox flag has no runtime readback.
See [the capability inventory](https://github.com/sympoies/nils-cli/issues/4391#issuecomment-7353341108)
and [the launch decision](https://github.com/sympoies/nils-cli/issues/4392).

The launcher checks inherited settings before the version probe and again in
the held bridge before ACP starts. An unverified configuration returns
`agy-restricted-config-unverified`. The checked surfaces are

- Workspace directories from the canonical caller cwd through the nearest Git
  root, or through the filesystem root outside a checkout. The launch refuses executable customizations in `.agents`, `.agent`,
  `_agents` and `_agent` (see [`.agents/` workspaces](#agents-workspaces)), and
  the repository's `.gemini/config.json` discovery redirect.
  [Customization discovery](https://antigravity.google/docs/customization-discovery?tab=cli)
- Personal hooks at `~/.gemini/config/hooks.json`, required absent, along with
  the plugin and agent manifests (`plugins.json` and `agents.json`) and empty or
  absent `plugins/` and `agents/` directories in the same location.
  `~/.gemini/config/mcp_config.json` admits only the empty default agy
  writes on every run; a file declaring a server is refused.
  [Personal configuration locations](https://antigravity.google/docs/settings)
- Owner-private `~/.gemini/antigravity-cli/settings.json`. The reviewed keys are
  `$schema`, `agentMode` (the empty value or `plan`), `toolPermission`
  (`request-review` or `strict`), and `permissions` with string arrays
  `ask` and `deny` and an empty `allow` array. The file may omit reviewed
  keys. The file may also hold the keys agy writes by default (listed below).
  A malformed file, unknown keys or values, and unverified directory or
  file ownership fail closed. The check opens only the settings file.
  [CLI settings](https://antigravity.google/docs/cli/reference) and
  [permission rules](https://antigravity.google/docs/cli-permissions)

The default keys in that settings file are admitted because none widens
capability. `colorScheme` and `model` are strings that select the theme and the
default model. `statusLine` has `type`, `command` and `enabled`, and `command`
must be empty because a command would run. `trustedWorkspaces` is a string
array whose trust only gates workspace-local hooks, agents, plugins and skills,
which the workspace check above already requires to be absent. `useG1Credits`
is admitted only as `false`.

Google AI credits stay off by admission, not by an override: `agy acp` has no per-process settings flag or credits option, and the launcher
never writes the provider's settings. A settings file with `useG1Credits: true`
is refused at launch, again in the held bridge, and before every prompt the
bridge forwards (the initial prompt and each guarded send), so a later edit to
true stops the bridge before that prompt is written. An absent key keeps the
vendor default of off, which the
[CLI settings reference](https://antigravity.google/docs/cli/reference)
documents as `useG1Credits` defaulting to false. The check reads the saved file, so a setting changed only in
provider memory without being saved is a residual risk. A started session records the verified state as
`agy_acp_credits: "disabled"` in the runtime record, and the launch publishes
no other value.

Both profiles project a bounded `current_turn.restricted_denial_count` and
retain it as `last_turn.restricted_denial_count` when the turn finishes.
Requests outside the selected approval policy receive a one-time rejection
or cancellation.
[ACP tool calls and permissions](https://agentclientprotocol.com/protocol/v1/tool-calls).

agy owns its authentication. The integration never reads, copies or logs agy
credentials or account state, including token files, account files and
credential-bearing environment values. Take account identity only from a
verified, read-only agy CLI authentication-status surface, projecting the
minimum identity needed for the binding. The authentication-status surface
remains unverified. If unavailable, leave account identity unknown and refuse
operations that require verified account identity.

Reuse [send](../../src/send.rs), the common part of
[guarded admission](../../src/send_guard.rs), and the existing attempt receipts
and output shapes. The tmux runtime provides liveness. The bridge provides
structured provider identity, idle and outstanding input proof. Terminal
composer checks apply to providers with a writable composer. For agy, the
empty-composer guard requires that the bridge has no staged or pending input.
Text with logical Enter maps to one `session/prompt` for the bound session
under the existing admission and claim fence. Require provider evidence
attributable to the exact input and request within the send budget. A status
line, queued request or local socket/stdio write gives insufficient evidence.
Preserve the consumed claim after an uncertain write or timeout.
[Send contract](send-v1.md).

The guarded send slice admits only literal text with one logical Enter, the
idle and empty-composer guards, and at most 32 KiB. Everything else stays
withheld: unguarded text, notice envelopes, slash commands, queued idle prompts
and structured prompts. The bridge loop is the only writer of the child. It
opens a turn only while idle, so a concurrent second sender is refused as busy
before any write, because the provider does not refuse two writers
(capability inventory row 9). The send is confirmed by the
first provider work of its turn within the send budget. A refusal before the
write leaves the claim reusable. A write without that evidence keeps the
consumed claim and reports `send-native-unconfirmed`.

Route wakes from [mailbox dispatch](../../src/serve/terminal_notification/mailbox_dispatch.rs)
through the same guarded ACP send. Reuse recipient-incarnation checks,
coalescing, generation and receipt policies, and the
[body-free reminder](../../src/coordination/notification_notice.rs).
Defer while the recipient is busy, needs input or has uncertain readiness.
Resolve ambiguous dispatches through the claimed generation's receipt.
Confirm a recipient-authorized read path within the restricted profile before
enabling wakes. If a helper is required, restrict it to the trusted
executable and exact recipient-scoped mailbox read. Other shell execution
stays disabled except the scoped delivery commands below.

The wake is the existing one-line text wake, the only wake form agy accepts,
and it rides the guarded send above: the bridge loop stays the only writer,
and the idempotency key `mailbox-<incarnation>-<generation>` makes a
generation wake at most once. A refusal before the write releases the claim
and defers the generation. A write without provider evidence keeps the
consumed claim, marks the attempt unknown and is never replayed. The
restricted recipient reads its inbox because the bridge allows an `execute`
permission whose command line is exactly the trusted helper's inbox read for
that session. Each matching request is allowed once, by its single `allow_once`
option. The grant is not scoped to a wake or a turn, because the command only
reads the recipient's own inbox.

That allowed read is provider work, not a restricted denial. Every request
the [scoped delivery policy](#scoped-delivery-policy) does not approve is
rejected and counted as before. The bridge and the wake derive that
command from the same trusted helper, so both must resolve the same executable.
[Mailbox notification contract](coordination-mailbox-v1.md#notification-ownership).

## Scoped delivery policy

An agy author must deliver work (git, forge-cli, validation) without opening
general shell execution. Three decisions, tracked in
[#4758](https://github.com/sympoies/nils-cli/issues/4758).

### Environment channel

`agent-session start --agent agy` admits `--env KEY=VALUE` through the shared
launch-env allowlist (`launch_env.rs`); `--agent-arg` stays refused. The
allowlist is non-secret by construction: names are upper-case, at most 128
bytes, matched against the secret-word deny list, and limited to the
`AGENT_RUNTIME_` switches plus exactly `FORGE_IDENTITY_PRINCIPAL`. A secret-like
or unlisted name is refused at start and again when the bridge reloads the
record. The bridge's `env_clear` child receives the record's validated values
on top of `HOME` and `PATH`. Nothing else is inherited.

### Scoped approval

The bridge keeps rejecting every permission request except the
[write approvals](#write-approvals) and an `execute` request whose
`rawInput.CommandLine` is one of

1. the recipient's exact inbox read (unchanged);
2. a plain `git` or `forge-cli` invocation, as defined below;
3. exactly one command string declared in the workspace Git root's
   `VALIDATION.toml` (`[[validation]] commands`), read once when the bridge
   starts (private regular file, at most 64 KiB).

A plain command is one command: no pipes, lists, redirects, substitutions,
globbing, comments or newlines. A `#` starts a comment only at the start of
an unquoted word, so `owner/repo#12` is one literal word
([#4846](https://github.com/sympoies/nils-cli/issues/4846)). Single-quoted
text is literal; double-quoted text may not contain `$`, a backtick or a
backslash.

For `git`:

- Only a fixed list of delivery subcommands is accepted (no aliases, `config`,
  `submodule`), and only `--no-pager`, `--no-optional-locks` and `-P` may
  precede it.
- Options that run another program, write a named file or read outside the
  repository are refused: `--exec`, `-x`, `--upload-pack`, `--receive-pack`,
  `--open-files-in-pager`, `-O`, `--output`, `--no-index`.
- Git accepts abbreviated long options and clustered short options, so a long
  option that is a prefix of a refused one, and any single-dash word containing
  `x` or `O` at any position, is refused too.

For both programs, a path operand (also after `--option=`) must stay inside
the workspace or the session's private temporary directory. A `..` component,
a `~` or `file:` form, and an absolute path under neither root are refused.
An attached value counts as an operand even in a cluster (`-saF/path`).

The [observed execute request](agy-capability-inventory.md) has a string
`CommandLine` and two metadata fields in `rawInput`. The bridge accepts
optional `WaitMsBeforeAsync` (nonnegative integer milliseconds) and
`toolSummary` (string). Only `CommandLine` selects the action. An optional
`Cwd` must be an absolute path string inside the same roots. Unknown keys,
wrong types and invalid directories cause an `unexpected-input` rejection
even for an inbox read.

Approvals use the request's single `allow_once` option and are not scoped to a
turn. Allowed commands are provider work, not restricted denials. Everything
else is rejected as before and counted in `restricted_denial_count`.

### Audit record

Every decision (approve or deny) appends one JSON line to a private file next
to the bridge socket: timestamp, session id, decision, reason code, tool kind,
program and git subcommand when classified, and the SHA-256 of the command
line. The command text itself is never recorded because it may carry
arguments the operator did not intend to retain. The policy exists before
the ACP handshake, so a permission request during session setup is rejected
and recorded as reason `setup`.

### Managed delivery tool

An agy author in a verified managed linked worktree can call the delivery tool
during an active restricted turn. The launch must assert the configured forge
principal through `FORGE_IDENTITY_PRINCIPAL`. The ACP provider must advertise
HTTP MCP support. The bridge creates a separate loopback endpoint and credential
for the launch. The provider shell continues to reject `BypassSandbox`.

The ACP permission request grants one matching call in that turn. Ending
or interrupting the turn clears unused grants.
A restricted linked-worktree launch with a principal refuses before readiness
if the execution context or HTTP MCP capability cannot be verified.
[Antigravity CLI 1.5.26 release notes](https://github.com/google-antigravity/antigravity-cli/releases/tag/1.5.26).

The tool offers five operations:

- `commit` with a semantic commit `message` for the staged changes.
- `push` for the checked-out branch on `origin`.
- `pr_create` with `title` and `body` for a draft PR from that branch.
- `pr_update` with a replacement `title` or `body` for the open branch PR.
- `pr_comment` with `body` for the same open branch PR.

The bridge binds the checkout, branch, default base and remote at launch.
It verifies those facts again before mutation, uses trusted installed
`semantic-commit`, `git-cli` and `forge-cli` with the bound principal, and
requires read-back of the repository and source branch before PR updates.

Signing and installed hooks retain their normal checks. Git configuration
and hook paths must resolve outside the provider's writable worktree and
session temporary directory. Any non-default hooks path must be declared in the
repository Git configuration by its owner. For a repository requiring
test-first evidence, the dispatcher can bind the evidence directory with
`--env AGENT_RUNTIME_TEST_FIRST_EVIDENCE_DIR=...`. The forge gate still
verifies that evidence against the delivered head. The tool accepts only
the fields of the selected operation and takes no shell command, paths,
destination or flags from the call.

The private `agy-approvals/<session>.delivery.jsonl` records refusals,
admissions and observed exits. An attempt ID pairs the admission with its exit.
Rows contain a request digest and bounded metadata. They omit request text,
credentials, and output from the delivery process. If an admitted attempt has
no verified result, check the branch or provider state before retrying.

### Write approvals

Owner-approved contract for slice N9
([#4398](https://github.com/sympoies/nils-cli/issues/4398)). The restricted
profile uses mode `plan` and exposes no ACP client filesystem or terminal
capability. agy performs the write itself after the bridge selects its option.

A permission request of kind `edit`, `delete` or `move` is approved with the
request's single `allow_once` option only when all of these hold:

- `rawInput` has a string `Path`. For an `edit`, `write_file` also requires
  string `Content` and permits boolean `Overwrite`, while `edit_file` requires
  both string `Target` and string `Replacement`. Other kinds use only `Path`.
  Extra keys are refused. An `args` copy, if present, equals `rawInput`.
- Each `content` item is a diff with a string `path` and `newText`.
  Optional `oldText` is a string or null.
- Every path in the request (`rawInput.Path`, each `locations[].path`, which
  may also carry `line`, and each `content[].path`) is absolute, has no `..`
  component, and after symbolic links are resolved lies inside the workspace
  root or the session's private temporary directory. The latter must resolve
  to the active backing directory owned by this session and state directory.
  An inherited system temporary directory grants no write access.
  A missing trailing part
  is resolved from its nearest existing ancestor. A link that does not
  resolve is refused, because a write would follow it.
- The request offers exactly one option whose kind starts with `allow`.

Reasons: `workspace-write` (approved), `path-outside-workspace`,
`unexpected-input`, `allow-option-ambiguous` and `other-conversation`.
Every rejection counts in `restricted_denial_count`. The audit row keeps the
`agent-session.agy-approval.v1` format. `tool_kind` is the request kind,
`program` and `subcommand` are null, and `command_sha256` is the SHA-256 of
the serialized `rawInput`. File contents and paths are never recorded.
Execute approvals keep the [scoped approval](#scoped-approval) rules.

Observed with agy 1.5.32 in mode `plan`: the first turn writes its plan into
agy's own state without a permission request. Once the plan is accepted, the
`write_file` (`{Path, Content}`) and `edit_file` (`{Path, Target,
Replacement}`) tools ask for kind `edit` with options `allow_once` and
`reject_once`. agy offers no file delete or move tool; such work goes
through `execute`. The resolution is checked when the request arrives.
A link that a concurrent command creates afterwards is the same trust
boundary as the `.agents/` snapshot below.

### `.agents/` workspaces

Decision: admit a workspace whose customization directories (`.agents`,
`.agent`, `_agents`, `_agent`, from the cwd up to the Git root) hold only
what agy reads as instructions, and keep refusing the rest.

Sources: [customization discovery](https://antigravity.google/docs/customization-discovery?tab=cli),
[hooks](https://antigravity.google/docs/hooks) and
[MCP](https://antigravity.google/docs/mcp).

- Instructions, admitted: `AGENTS.md`/`GEMINI.md`, `rules/*.md`,
  `skills/*/SKILL.md` and the skills and rules manifests. They only steer the
  model and are loaded as the repository owner wrote them.
- Executable, refused: `hooks.json`, `mcp_config.json`, `plugins.json` and
  `agents.json` at any depth (scan limited to six levels and 4096 entries),
  and a non-empty top-level `plugins/` or `agents/`. They add code or tools
  outside the permission bridge, so the personal configuration may not hold
  them either.
- Links: a symbolic link must resolve to a regular file inside the directory
  that holds the customization directory. Other links are refused. The
  executable bit of a file is not checked: agy reads instruction files and
  never runs files from these directories.

The repository's `.gemini/config.json` redirect stays refused.

Admission is a snapshot taken at launch. An approved `git` command can later
write a refused entry such as `.agents/hooks.json` into the checkout. The
operator rule is to restart the session after such a change; the bridge does
not re-scan per prompt. Names are compared exactly, so a case variant on a
case-insensitive filesystem is not recognised, and the temporary-directory
root is lexical and trusts the session's private `TMPDIR`.

## Activity, completion and interrupt

Project bridge observations into the existing [turn-state contract](../turn-state-contract.md)
and [state view](../../src/activity/state_view.rs). Admit a turn only when
the ready runtime has proven idle with no pending input. Record in-flight
work at dispatch. Correlate ACP updates by session and launch, and the
terminal `session/prompt` response by request. A matching response supplies
the foreground outcome. Distinguish cancellation, refusal and exhaustion
from normal completion. Quiet output, an individual tool response and
subprocess exit give insufficient evidence of completion.

Use the existing authorized interrupt path to send ACP `session/cancel`
through the bridge. Under the existing lifecycle fence, bind the request
to the current incarnation and exact active turn. Confirm interruption
only when the matching prompt ends with a cancelled outcome. Report the
actual outcome if the turn completes first and an unknown outcome after a
timeout. An idle session returns `no_active_turn`. Cancellation alone gives
insufficient evidence of idle.
[ACP cancellation](https://agentclientprotocol.com/protocol/v1/prompt-turn#cancellation).

| HTTP status and code | Condition |
| --- | --- |
| `409 session-incarnation-conflict` | The caller's expected incarnation is stale. |
| `409 agy-interrupt-unsupported` | This runtime has no verified ACP cancellation support. |
| `409 agy-interrupt-busy` | Another mutation holds the turn fence. |
| `409 agy-interrupt-target-changed` | The admitted binding or active turn changes before dispatch. |
| `503 agy-interrupt-unavailable` | Bridge control or current turn state is unavailable. |
| `502 agy-interrupt-outcome-unknown` | A dispatched interrupt reaches its deadline without matching terminal evidence. |

Google documents `SessionStart`, `PostInvocation` and `Stop` hooks.
`PostInvocation` covers an individual model invocation. Verify whether agy's
ACP prompt response implies that background work has also ended. If it can
return while work remains, require a runtime- and turn-bound `Stop` with
`fullyIdle: true` or an equivalent authoritative signal before admitting the
next prompt or wake. Use the existing
[provider activity adapter](../../src/activity/provider.rs) to project
allowlisted metadata from any hook. Missing, stale or ambiguous evidence
leaves admission closed. [Antigravity hooks](https://antigravity.google/docs/hooks#stop).

The restricted profile reports the denial count and exposes no approve/deny
controls. The bridge decides every permission request itself, when the
request arrives, under the [scoped delivery policy](#scoped-delivery-policy):
the recipient's own inbox read (described with the wake route above), the
scoped delivery commands and, for N9, the [write approvals](#write-approvals).
No request is left pending for an operator, so guarded send and wake never
wait on an approval.

## Transcript and resume

The canonical transcript for reads is the on-disk JSONL at
`<app_data_dir>/brain/<conversationId>/.system_generated/logs/transcript_full.jsonl`,
which retains complete request envelopes in agy 1.6.0. Resolve that relative path
under the configured root for the bound launch, using the validated
conversation ID. Use a hook-supplied path only as a consistency check.
Restrict lookup to bound sessions. Reuse
[bounded file reading and continuity checks](../../src/provider_prompt.rs) and
[history projection](../../src/provider_history.rs). Anchor reads beneath the
trusted root, reject symlink escapes and non-regular files, and bound bytes,
records, and time. Leave incomplete tails outside the cursor. On replacement
or truncation, invalidate the old cursor through the existing history
contract. [Antigravity hooks and transcript path](https://antigravity.google/docs/hooks#input-and-output-contract).

Decode provider rows into the existing conversation frames and bounded
[history pages](../../src/provider_history/messages.rs), preserving roles,
stable row identity and cursor order. Exclude internal rows and unverified
tool or wake rows from user messages. The same frames apply if a later
verified transport uses a different provider source. The current design reads
history from the bound file. ACP load replay restores provider context on
resume, without becoming a second history feed or a live activity signal.

Expose prompt and response text through the authorized history response.
Keep raw ACP or hook payloads, prompts, responses, tool commands, arguments
and results, credential or account values, attachment and workspace paths,
and provider stderr out of logs, traces, errors, activity, pane output,
automatic previews, audit rows and receipts. Bound transient buffers,
restrict them to the owning session and discard them when consumed or when
the runtime is replaced.
Glance and capture read the metadata-only pane, with its bounded scrollback.
[Serve history](serve-history-v1.md).

Resume admits only a managed `agent-session resume` of a stopped
interactive agy session; `start --agent agy --resume`, restart, clear and
automatic resume stay refused. Resume loads the conversation the prior
launch published, and only after it proves that launch's bridge and
provider stopped. Resume stays same-host and same-profile, with exact IDs
throughout.

The new bridge takes the
[conversation lock](../../src/start_resume.rs) before it spawns the
provider and holds it for its lifetime, because agy itself admits a second
writer. A held lock is refused as `agy-resume-writer-live`, and another
record running the same conversation as `resume-source-live`.

Under ACP the bridge requires `loadSession`, else `agy-resume-unsupported`,
then sends `session/load` once with that ID and the bound working
directory. It consumes the replay without opening a turn or writing the
pane. A replay frame or load result for another conversation is refused as
`agy-resume-conversation-mismatch`. The bridge then re-applies the model
and the restricted mode, which agy does not persist, before readiness.
[ACP session setup](https://agentclientprotocol.com/protocol/v1/session-setup).

The published process record carries its launch ID, so readiness compares
only this launch's processes. Stop proof still checks every recorded
process.

## Capability inventory gates

Verify the following assumptions in the separate inventory and in a
disposable real-CLI smoke. Withhold the affected operation while its
assumption is unresolved.

The sanitized record for agy 1.5.22 is
[the agy capability inventory](agy-capability-inventory.md). Most rows are
a single observation, not a reliability rate.

| Assumption to verify | Gate if unresolved |
| --- | --- |
| ACP spans turns, returns a bindable identity, and preserves an enforceable restricted profile across launch and resume. Determine the supported read-only authentication-status surface. | Withhold restricted launch if the profile cannot be proved. Withhold operations requiring account identity if it cannot be proved. |
| ACP provides attributable input evidence and a correlated terminal outcome, including on cancellation. Verify whether the response proves full idle or requires a bound hook. | Withhold send, interrupt or idle admission as affected. |
| A woken recipient can invoke the authorized inbox reader under restricted policy. | Keep wakes deferred. |
| ACP persists the documented transcript file. Verify supported row types, identity and offset behavior across append, partial write and compaction. | Withhold transcript projection. |
| ACP advertises load and resumes the same persisted conversation selected by `--conversation`, using a stable ID or verified mapping. Verify prior-writer detection. | Withhold resume. |

## Implementation slices and verification

Land slices in dependency order. Sizes are relative PR estimates. Automated
tests use a fake stdio provider, synthetic rows and isolated state. Each
implementation PR also records the real CLI version, a disposable-session
smoke, and sanitized results. The design PR uses repository docs checks.
Use the optional initial prompt to exercise activity and interrupt before
standalone guarded send is enabled.

| Slice | Size | Fake-provider assertion | Manual smoke on real agy |
| --- | --- | --- | --- |
| N3 Launch and identity | L | Bind one bridge and child to the managed incarnation. Refuse missing policy, invalid peer or runtime binding, and unproved teardown. Verify read-only attach metadata and input refusal, serve reconnect, and bounded buffering. | Run `agent-session start --agent agy` for a restricted session, check its read-only pane and identity, reconnect serve, and verify teardown. |
| N4 Idle, completion and interrupt | M | Correlate work, denial counts and terminal events. Cancel only the active turn and return the typed interrupt refusals. Missing evidence, transport loss, or background activity keeps admission closed. | Observe working and idle through `activity status`. Trigger a restricted denial, interrupt an active turn, and observe its terminal result. |
| N5 Guarded send | M | Dispatch one eligible text prompt. Busy, identity drift and a possible write followed by timeout preserve guard, claim and receipt semantics. | Send a harmless prompt and verify receipts and refusal while another turn runs. |
| N6 Mailbox wake | M | Send one body-free wake per eligible generation to the exact idle recipient. Busy defers, and ambiguity retains the claim. | Deliver a test message, observe wake, and have the restricted recipient read its inbox. |
| N7 Transcript read | L | Normalize synthetic provider rows into existing frames and pages. Verify wrong identity, unsafe path, partial or replaced file, and privacy canaries. | Ask real agy to produce a disposable two-turn transcript. Read its normalized frames through the authorized history route and verify diagnostic privacy. |
| N8 Resume | M | Load the exact conversation once after verified stop. Refuse live writers, missing capability and ID mismatch. Replay creates no new turn. | Stop and resume a disposable session, verify continuity and exact-ID parity, then stop the new writer. |
| N9 write-capable permission handling | Implemented ([#4398](https://github.com/sympoies/nils-cli/issues/4398)) | Approve a non-`execute` write request only when every path resolves inside the workspace root or the private temporary directory; see [Write approvals](#write-approvals). | A disposable session edits a file in a scratch checkout and opens a draft PR through forge-cli. |

### Inventory dependencies

The design recorded these gates and
[the capability inventory](agy-capability-inventory.md) (#4491) verified them;
the row numbers below cite that record. Each implementation slice cites the
rows it depends on; rows whose verdict is unknown or not supported are marked,
with what the slice withholds because of them.

| Slice | Inventory rows | Unknown or not supported, and what the slice withholds |
| --- | --- | --- |
| N3 Launch and identity | 1, 2, 3, 6, 7 | Row 6 (mode not persisted; sandbox unknown): the profile is re-applied and re-verified at every launch and sandbox is admitted by flag alone. Row 7 (identity not supported): account identity stays unknown and operations requiring a verified identity are refused. |
| N4 Idle, completion and interrupt | 3, 4, 5 | Row 5 (idle unknown beyond the prompt response): the response is the only idle proof, so missing or unattributable evidence closes admission. Row 3 is supported with gaps (no turn or message id): correlate by request and session. |
| N5 Guarded send | 3, 5, 9 | Row 9 (writer lock not supported): the provider loses a second writer's turn, so the bridge loop is the only writer and a concurrent sender is refused busy. Row 5 (idle unknown): a turn opens only while the bridge proves idle. |
| N6 Mailbox wake | 3, 5, 9, 10 | Row 10 (supported per call): each inbox read needs a fresh `allow_once` and there is no persistent allow over ACP. Rows 5 and 9: the wake defers while the recipient is busy or uncertain and rides the single-writer path. |
| N7 Transcript read | 8 | Row 8 is supported for append-only persistence, row types, identity and offsets, but partial write and compaction are unobserved: projection that depends on them is withheld and incomplete tails stay outside the cursor. |
| N8 Resume | 2, 6, 9 | Row 2 (load supported): admitted for a managed resume of a stopped session. Row 9 (writer lock not supported by agy): agent-session enforces a cross-process writer lock instead. Row 6 (mode not persisted): mode is re-applied after load. `start --agent agy --resume`, restart, clear and automatic resume stay withheld. |
| N9 write-capable permission handling | 3, 6, 10 | Row 6 (mode not persisted) and row 10 (no persistent allow over ACP) still hold: the profile stays `plan`, and each write is approved once, per request, under the [write approval](#write-approvals) path rules. |
