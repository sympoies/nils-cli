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
equivalent permission policy, input confirmation, cancellation, full idle and
exact-ID resume. Its permission policy can soft-deny tools while reporting
run success. Any fallback is a separate design decision before launch.
A failed or uncertain live ACP attempt remains bound to its original
transport and receipt. [Headless mode](https://antigravity.google/docs/cli/headless).

### Process ownership and recovery

Reuse [managed tmux launch](../../src/startup.rs), runtime incarnation and
generation, verified stop/restart/delete, and the
[single-writer rule](session-runtime-v1.md#single-writer-rule). The bridge
holds the conversation lease and records child identity for process-tree
verification. It accepts control only in the current runtime, workspace
and conversation binding. Publish the verified bridge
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
| Startup or provider death | Readiness requires the ACP version, exact provider identity, verified launch mode, and initial idle evidence. Child exit, EOF, or a malformed handshake fences further input and invalidates idle. Record the exit category and preserve any unresolved send receipt. |
| Hung turn | Time-bound the client request and preserve an uncertain receipt after a possibly effective write. Keep admission closed. The interrupt path can cancel the exact turn. A missing terminal response leaves the outcome unknown and routes recovery through verified stop or restart. |
| Serve restart | Reconnect to the live bridge after verifying its socket, runtime generation, and conversation. Reconcile the current frontier and outstanding receipt before authorizing input. An uncertain or replaced bridge cannot authorize replay or a second writer. |
| Orphan cleanup | The child stays inside the recorded runtime ownership boundary. Bridge exit closes ACP and requests child termination. Reuse verified runtime teardown to reap remaining descendants and remove the bound socket. Missing stop proof blocks another writer even if the pane has vanished. |
| Backpressure | Bound frames, queues, deadlines, and retained state. Refuse new input before writing to ACP when the control queue is full. Drain provider output independently of pane viewers. Drop optional display summaries with a count, and fence the runtime if required control evidence overflows or becomes unreadable. |

### Console session surfaces

Expose server-derived `session_mode: "structured"`, `terminal: "none"`,
`terminal_input: "read_only"` and `session_controls` on agy session summaries
and detail, as [session modes](serve-session-modes-v1.md) defines. Clients show
no terminal view. The existing authorized attach route still streams the live
bridge pane as a diagnostic. The pane displays bounded turn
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
| agy | The ACP bridge runs `acp --stdio` with full access and confirms `default` mode. The bridge selects a single verified `allow_once` for understood commands, file reads and scoped file writes during the bound conversation's active turn, after a private audit write. | Reviewed agy settings and instruction-only workspace customization. Executable customizations and credential overrides are refused. |

Codex and Claude permissions depend on their native configuration. agy
shell commands run with the launching OS account's access, which lets tools
reach their normal signing and network services. Direct ACP write
approvals still require every referenced path to resolve inside the worktree
or the verified private session temp directory. [Read approvals](#read-approvals)
have no such limit, because a command can read the same files. Native agy
settings can decide a tool call before ACP sends a request. Git hooks, signing, forge
authorization and branch protection govern delivery.
[Antigravity ACP permissions and flags](https://antigravity.google/docs/ide/extensions/acp/#permissions).

`agent-session start --agent agy` and a Console create launch the same single
mode. The launch requires agy 1.5.32 or newer and a verified Git worktree
whose root does not contain the provider home. Before probing the version
and `--stdio` flag, the launcher verifies that the executable is an
owner-controlled installation outside Git checkouts. The bridge rechecks the
pinned executable identity before spawn. Managed resume loads the recorded
conversation in the same mode, and guarded sends and interrupts bind to the
launch generation. A record written before the single mode can carry an
`agy_acp_profile` runtime value; the launch ignores it.

The session starts with empty ACP client capabilities and no MCP servers.
The child environment contains the canonical `HOME`, `PATH`, and validated
public launch switches such as `FORGE_IDENTITY_PRINCIPAL`, plus the operator's
agy self-update opt-out described below. The launch admits only an empty
`permissions.allow` and rejects credential configuration keys. A
permission request during ACP setup is always rejected. Approval uses the
turn active when the bridge starts receiving the frame. A request received
while idle or during an earlier turn is refused. Shell requests with an
explicit working directory must resolve inside the verified worktree or the
session's private temp directory. The private approval audit holds bounded
decision categories and digests, with provider stderr discarded.

## Launch and guarded input

The launch is not pinned to one agy version (#4815): agy updates itself, and
each launch checks behavior instead. The launcher requires a runnable
executable (`agy-autonomous-executable-unavailable`) of agy 1.5.32 or newer
(`agy-autonomous-version-unsupported`) whose `acp --help` lists `--stdio`
(`agy-autonomous-flags-unverified`), then runs the ACP handshake and models
listing checks below. The version is recorded as `agy_acp_version`. The serve
`agy_create` capability runs the same executable, version and flag checks and
reports the first refusal as `agy_create_refusal`.

The launch uses fixed `acp --stdio` arguments in the canonical caller cwd and
the provider home. A fresh `account` selects an isolated access-only home on
the destination. Before ACP the launcher verifies complete usage and checks
[the applicable quota windows](serve-session-create-v1.md#session-creation).
Omitting the account uses the launcher's `HOME`. The launcher canonicalizes and
verifies that directory and pins it for the bridge and its child.

The launcher checks the selected model against the installed models.
`--model` or the `AGENT_SESSION_AGY_MODEL` launch switch takes precedence over
the launcher environment. The bridge requires a confirmed family echo for the selected
model and verifies `default` mode. The pane
reports the verified mode. A mode change in either ACP update shape fences
bridge control. The bridge selects the provider's reject option on every
permission request it does not approve and supplies no client filesystem,
terminal or MCP capabilities.
See [the capability inventory](https://github.com/sympoies/nils-cli/issues/4391#issuecomment-7353341108)
and [the launch decision](https://github.com/sympoies/nils-cli/issues/4392).

### Self-update opt-out

agy replaces its own executable in the background, which a managed session
depends on. An operator who cannot let it do that sets
`AGY_CLI_DISABLE_AUTO_UPDATE` in the environment agent-session runs in, and
every agy process agent-session starts carries it: the version probe, the
`acp --help` flag probe, the `models` listing probe and the ACP provider the
bridge spawns all build through one cleared child command.

The bridge runs in a tmux pane, so the pane rather than the daemon environment
is what the provider spawn reads. The daemon therefore pins the name into each
new pane with the same `-e` assignments it uses for `PATH` and the account
roster, pinning an empty value when the daemon has none. Without that pin a
tmux server that outlives the setting would hand the provider the value the
server started with, and a value the operator removed would stay active.

The name and its effect are confirmed against the agy 1.6.4 executable, which
logs `Auto-update disabled via environment variable AGY_CLI_DISABLE_AUTO_UPDATE`
in place of `Spawned background update process` when the variable is `true`.
`true` is the confirmed value. agent-session forwards the value verbatim: it
neither interprets it nor supplies a default, and an empty or absent value is
not forwarded, so no other inherited name reaches the provider.

This is a pass-through of the agent-session environment, not a public launch
switch. It is not persisted as `launch_env` and cannot be set with `--env`,
because the launch-env allowlist admits only `AGENT_RUNTIME_` names and the two
named exceptions. A pane keeps the environment it was created with, so a
session started before the setting stops and starts again to pick it up.

The launcher checks inherited settings before the version probe and again in
the held bridge before ACP starts. Both checks return
`agy-autonomous-config-unverified` with a stable `error.details.reason`.
The bridge records only the reason so the launcher can reproduce the same
message without forwarding file contents, setting values or unknown keys.

| Reason | Failed check |
| --- | --- |
| `cwd-not-canonical` | The working directory cannot be resolved or its recorded path is not canonical. |
| `outside-git-checkout` | No ancestor of the working directory, including the directory itself, has a Git marker. |
| `checkout-unverified` | The Git marker is invalid or the checkout root cannot be confirmed. |
| `workspace-customization` | A workspace customization adds hooks, MCP servers, plugins or agents. |
| `workspace-scan` | A customization directory, entry, link or scan limit prevents verification. |
| `repository-config` | The repository contains `.gemini/config.json`. |
| `home-unavailable` | The provider home is missing or cannot be resolved. |
| `home-in-workspace` | The checkout contains the provider home or is itself the provider home. |
| `personal-customization` | Personal manifests, extension directories or the MCP configuration fail admission. |
| `directory-permissions` | A provider directory has the wrong type, owner or write permissions. |
| `path-unreadable` | The launcher or bridge cannot inspect a configuration path. |
| `settings-file` | The private file check or bounded read of `settings.json` failed. |
| `settings-schema` | The JSON is malformed or has unknown keys, duplicate keys or invalid field types. |
| `settings-value` | A recognized setting has a refused value. |

The checked surfaces are

- Workspace directories from the canonical caller cwd through the nearest Git
  root. A cwd outside a checkout is refused. The launch refuses executable customizations in `.agents`, `.agent`,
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
  (`request-review`, `strict` or `always-proceed`), and `permissions` with string arrays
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

The bridge projects a bounded `current_turn.restricted_denial_count` and
retains it as `last_turn.restricted_denial_count` when the turn finishes.
Requests outside the [approval policy](#approval-policy) receive a one-time
rejection or cancellation.
[ACP tool calls and permissions](https://agentclientprotocol.com/protocol/v1/tool-calls).

agy owns authentication. For an access-only login, the launcher checks the
owner-private login file and keeps only the expiry in memory. Both admission
and expiry checks follow the inner marker in `antigravity-cli`. Linux launches
and model checks set `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` in the clean child
environment. This matches agy-cli renewal on agy 1.6.4 and 1.6.5. A login
with only the parent marker and no usable original login needs a new install
or profile switch before managed use. The launcher never
copies a credential into a session record or log. Login renewal remains
external. The expiry does not establish account identity.

Access-only launches additionally require `agy acp --process-per-session`.
In agy 1.6.2 each worker keeps the login it loaded at startup. Before a
guarded send or mailbox wake, an idle bridge checks the login again. An
expired login or one with at most 30 seconds left yields `agy-login-expired`
before sending the prompt. A changed expiry triggers `session/close` and
`session/load` for the exact conversation on the same ACP connection. The
new worker reads the renewed login. The bridge drains history and verifies
the configured model and default mode before writing the prompt once.
Access-only sends allow up to five additional seconds for this setup.
The check and the reload run before the send claims its idempotency key, so a
refusal here leaves the key free.

After a correlated `agy_login_expired` failure, the bridge records the
failed turn at once. It can then reload once with a strictly newer
access-only login that has more than 30 seconds remaining. agy fails a
request with about 300 s of the login remaining, and the renewal authority
renews only inside that last 300 s, so the pulled renewal lands after the
failure: the bridge waits up to 360 s for it, the renewal window plus one 60
s pull budget. Renewals observed after the failure reached the replica 34-52
s later, inside that budget.

If the ACP front is still running when the newer login appears, the bridge
reloads the worker in the same conversation and runtime. It sends one fresh
prompt asking agy to continue from recorded history and skip completed work.
Setup replay stays outside the live turn. The original prompt is never sent
again. The usual approval policy applies. A second expiry ends automatic
recovery.

The failed turn is on record before the wait starts, so it is kept when the
provider exits or the session stops during the wait. The record does not
open input: input stays busy during the wait, the reload and the
continuation. A guarded send gets a pre-write busy refusal, and a mailbox
wake stays queued until the next proven idle.

An interrupt accepted for the original turn suppresses recovery. An
interrupt during the wait ends it at once and sends no continuation. An
interrupt during reload lets setup finish and suppresses the continuation
prompt. Session stop and delete kill the runtime and are not delayed by the
wait. Once sent, the continuation uses normal cancellation.

If the front stays live, reaching the deadline without a newer usable login adds
`last_turn.continuation_refused: "no_newer_login"` to that record. It
changes nothing else, and it is not written once another turn has started.
If the write fails, only the reason is missing and input still opens.
Nothing continues automatically, and a later guarded send or mailbox wake
works on a landed renewal through the ordinary idle path without a restart.

A turn whose command lacks a correlated process exit is recorded immediately
with `continuation_refused: "unconfirmed_command"`; waiting cannot produce
the missing exit evidence.

A matched expiry with an outstanding ACP tool call never continues
automatically and never replays a prompt. The bridge records the failed turn
and then needs a new worker. A tool update that arrives after a matched
expiry, also while a recovery is pending, leads to the same state. The state
is not idle: shell reservations and interrupts are refused as unavailable.

During the renewal wait, the bridge checks for a partial frame, buffered
output and readable bytes in the provider pipe. It checks the output again
after capturing the worker tree. Pending output defers `session/close` until
the bridge reads it. A late tool update ends automatic recovery. A partial
frame that remains incomplete at the deadline prevents continuation.

If the ACP front exits during the wait or reload after a matched expiry,
the session stops with `agy-login-expired`, even with a newer login on disk.
This also applies when the output ends partway through a frame. A complete
malformed frame still reports a protocol error. The bridge never starts
another front or sends a continuation after that exit. The next user
or mailbox message can start a new worker. A worker exit alone does not end
the wait while the front remains live. An exit without a matched expiry
keeps its ordinary provider error.

If the late update arrives before the response to `session/close`, the reload
finishes but the continuation is not sent. The next send then needs no other
login, only the proof below that the old worker has ended. Tool updates after
that response are replayed history. The same holds for the reload of an idle
bridge after a matched expiry: the send first waits for that proof.

The next guarded send or mailbox wake asks the bridge to replace the worker
before it claims its idempotency key:

- With a strictly newer login that has more than 30 seconds remaining, the
  bridge reloads as above and becomes idle. The send then claims its key and
  writes its prompt once. An unchanged login
  does not qualify, because agy rejects a login minutes before its recorded
  expiry.
- Without one the sender gets `agy-login-expired`. Nothing is written, and the
  key stays free, so the same send or wake works once the login arrives.
- If the old worker is not proved to have ended, or a late frame is only
  partly received, the sender gets `agy-worker-unsettled` before any write.
  The message was not sent and its key stays free, so a retry is safe
  (`safe_to_retry: true`). The next send or wake checks again, and the state clears
  when the old worker has exited and its commands have ended. If it persists,
  a verified stop and a managed resume clear it.

A command that the failed worker had started does not survive the
replacement. Work it had already done stays done. Before `session/close` the
bridge records the processes below each direct child of the agy front process
with their start times. If there is one direct child, it is the worker. After
it has exited, the bridge kills only the processes whose descent from it is
proved: two process lists agree on every parent, and the start time matches
again at the kill. This includes background processes that the worker still
owned. Nothing is selected by name or command line.

Nothing tells the worker from another direct child of the front process.
With more than one, the bridge kills nothing, and the worker counts as ended
only when all of them and the processes below them have exited. The send is
refused if that is not the case after one second, or if a descent is not
proved. A helper that keeps running beside the worker therefore keeps input
refused. The send is also refused if the front process has no direct child:
then no exit could prove that the worker ended.

One live agy 1.6.4 session on Linux had the worker as its only direct child;
macOS is unmeasured. A process that had detached from the worker before the
record was made is not tracked, and neither is one that the worker starts
between the record and its exit. Whether agy itself ends such a command is
unmeasured.

Tool calls that the old worker first reports before its end is proved also
count as old ones. Updates for old tool calls are ignored after the
replacement. They neither close input nor confirm the new prompt. A
`tool_call` that starts a call under an old ID counts for the new worker. A
stray response, a permission request outside a turn, a tool update without
a call ID, or an update for another session still closes input for good. So
does an open tool call or late work after any other terminal response. A session without an
access-only login has no replaceable worker, so it also closes.

Automatic continuation has a further condition. A command needs a
correlated terminal tool update with an integer `rawOutput.exit_code` to
establish process exit. The bridge tracks unconfirmed commands across turns
on the current worker.
Missing exit evidence or exhausted tracking capacity suppresses automatic
replacement. After an otherwise idle turn, a later guarded send or mailbox
wake can still replace the worker through the ordinary idle path. How
often agy omits an exit code for a foreground command is unmeasured. A
turn with such a command is ineligible for automatic continuation.
[ACP capability inventory, rows 5 and 10](agy-capability-inventory.md#inventory).

### Quota errors

Measured with the agy 1.6.4 ACP server on Linux against a loopback backend
that returned HTTP 429, with a synthetic login and synthetic text. No account
quota was used.

The worker log has `agent executor error: … transport error
(ResourceExhausted, HTTP 429): …`. That text never reaches an ACP client. The
client gets this order, with no error field in either frame:

1. One `agent_message_chunk` with a warning line of its own.
2. About 1 ms later the matching response with `stopReason: end_turn`.

The error details of the backend select the warning text:

| Backend details | Text after `⚠` |
| --- | --- |
| None | `RESOURCE_EXHAUSTED (code 429): <server message>` |
| `QUOTA_EXHAUSTED`, message marked user-facing | `<server message>` |
| `QUOTA_EXHAUSTED`, message not user-facing | `You have exhausted your quota on this model.` |

The server messages seen in worker logs differ in their sentence but end with
`Resets in <duration>.` A production capture (agy 1.6.4, 2026-12-25) shows
the second row: one `agent_message_chunk` 0.2 to 0.4 seconds after the prompt,
then the response with `stopReason: end_turn` at most 1 ms later, with no
error field in either frame. The text after `⚠` is the server message, with
no status code, and ends with `Resets in <duration>.` The bridge accepts all
three rows. It uses the code, agy's own fixed sentence or the reset at the
end, never the server's sentence.

The order is the same after a completed command and with a command that still
runs in the background. In the second case the command is an open tool call
when `end_turn` arrives. When the command ends, agy sends its terminal tool
update and then a second warning, both outside any prompt. The background
case was measured only against the loopback backend; no production capture
covers a quota error while a background command is still open, so that part
remains an assumption for production.

A 429 that agy does not classify as quota is retried for about 140 s without
any ACP output. The turn then ends in the same order, without a reset time.
A `RATE_LIMIT_EXCEEDED` error ends with agy's high-traffic warning. The bridge
does not treat that one as a quota error.

The bridge records the failed turn with
`provider_failure_kind: "usage_exhausted"`, and `last_turn.usage_resets_at`
when the text names a reset. It keeps no provider text. The warning must be
the last text of its turn: an answer that quotes it and continues is ordinary
work.

- Without an open tool call the bridge is idle again and admits new input. It
  does not check whether the quota has reset.
- With an open tool call the turn leaves `working`, but idle is not proved.
  Input closes for the rest of the runtime, as after any other response with
  an open tool call. A verified stop and a managed resume open it again.
- A guarded send whose turn had only the error reports `agy-quota-exhausted`
  with `resets_at`. A mailbox wake reports the same reason. Both keep their
  claim, and nothing is sent again automatically. A clear whose initial prompt
  had only the error reports it too, with `prompt_sent: true` in its receipt.

### Send transport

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
first provider work of its turn within the send budget.

A pre-write refusal leaves the claim reusable. A write without evidence keeps the
consumed claim and reports `send-native-unconfirmed` on timeout or lost
confirmation. When a correlated terminal response arrives without provider
work the result is `agy-no-provider-work`. An echo of the user's text, an
empty text chunk and a stop reason alone cannot confirm submission. agy
1.6.2 can also emit an expired-login executor error as assistant text and
then return `end_turn`. The bridge records a failed turn even if earlier
work already confirmed submission. An error-only turn reports
`agy-no-provider-work` and keeps the claim. The sender gets this result
even when the bridge then continues the turn with a newer login, so inspect
the recipient before sending the task again.

#### Late settlement

agy can start work after the sender stopped waiting. The bridge then settles
the recorded attempt. It never sends the prompt again.

1. Before a keyed send, the sender stores a fresh random token in the durable
   claim. The claim already binds the session, its creation, the launch and the
   conversation. For the serve route, the token is in the dispatch record of the
   claim, which has the same binding. The token travels in the same control
   request as the prompt.
2. Before it writes the prompt, the bridge creates the private file
   `send-delivery-<token>.json` in the session directory. The file names the
   launch and the conversation that the bridge serves. If the bridge cannot
   create the file, or a clear replaced the conversation, it refuses and writes
   no prompt.
3. The bridge keeps the file with the active request, independent of the
   sender's connection. The first provider work seals it as `provider_work`. A
   matching terminal response without work seals it as `no_provider_work` or
   `quota_exhausted` with the reset time. The first seal is final. The bridge
   writes it before the sender gets its answer. A continuation or a clear never
   inherits the file.

Readers start from the claim and compare the launch and the conversation in
the file with it. A file that is missing, damaged, unsealed or in conflict
leaves the attempt unresolved. So does a lost provider or a partial write. The
file holds no prompt, key or provider text and stays as long as the claim.

Immediate and late answers use one rule for provider work: nonblank assistant
or thought content, other supported content, a plan, a tool event with an ID,
or a permission request, also a denied one. ACP updates name no prompt. The
bridge therefore counts a frame only if its first byte arrived during the
active request, and a permission request only if it names the served
conversation. Any other such frame closes admission and proves nothing.

Each launch publishes the capability `agy_delivery_v1`, because a bridge that
stays up across an upgrade rejects an unknown request field. A send to such a
bridge carries no token and settles only from its synchronous answer.

Route wakes from [mailbox dispatch](../../src/serve/terminal_notification/mailbox_dispatch.rs)
through the same guarded ACP send. Reuse recipient-incarnation checks,
coalescing, generation and receipt policies, and the
[body-free reminder](../../src/coordination/notification_notice.rs).
Defer while the recipient is busy, needs input or has uncertain readiness.
Resolve ambiguous dispatches through the claimed generation's receipt.

For a dispatched author, the launch prompt starts one turn. After
`end_turn`, an eligible mailbox generation starts a new `session/prompt`
with a fresh request ID on the same conversation. The bridge remains the
only writer. The idempotency key `mailbox-<incarnation>-<generation>`
allows at most one submission per generation. A proven pre-write refusal
releases the claim for retry. A write without evidence of work keeps the
claim as `attempt_unknown` and is never replayed. The notification scan reads
the [late settlement](#late-settlement) of that claim, also after a daemon
restart. Provider work submits the covered generation. An ending without work
records its reason once. A newer generation keeps its own wake.

The ACP wake names the trusted executable and recipient in both the
`message inbox` and `message show` commands. Use the inbox IDs to read
unread bodies, verify sender and scope, continue the authorized assignment
and reply with the revision from `show`. The [approval policy](#approval-policy)
applies to every command. Prompt submission, a read revision and a delivery
handoff are separate observations. The dispatcher should check the receipt
and outstanding work before requesting another turn. There is no automatic
loop after a terminal response.
[Mailbox notification contract](coordination-mailbox-v1.md#notification-ownership).

For cross-machine dispatch, start agy from the dispatcher's authenticated
session with `agent-session start --via-console --machine MACHINE --agent agy
--cwd CHECKOUT`. Console registers the child's ownership for the exact
incarnation. A direct launch registers the local broker. The relay requires
both a Console ownership grant and a ready broker. Console start forwards the
caller's optional `AGENT_SESSION_AGY_MODEL` through the public launch switches,
and model admission runs on the destination.

In `agent-session list --format json`, agy rows with a journal projection
include `state` (turn phase), `activity` (latest semantic event kind, when
available), and `last_activity_at` (event time or the phase-change time when
there is no semantic event). They come from the same projection as `turn_state`.

## Approval policy

### Environment channel

`agent-session start --agent agy` admits `--env KEY=VALUE` through the shared
launch-env allowlist (`launch_env.rs`). The allowlist accepts non-secret
names that are upper-case, at most 128
bytes, matched against the secret-word deny list, and limited to the
`AGENT_RUNTIME_` switches, `FORGE_IDENTITY_PRINCIPAL`, and
`AGENT_SESSION_AGY_MODEL`. A secret-like
or unlisted name is refused at start and again when the bridge reloads the
record. The bridge consumes the model switch during launch. The child receives
the other validated switches, `HOME`, `PATH`, and its own managed mailbox
context. The context identifies the session, runtime, state directory, pinned
helper and private capability-file path. Daemon and relay credentials stay
outside the child environment.

### Command approval

During the bound conversation's active turn the bridge approves an `execute`
request by its single `allow_once` option when the request is understood. The
[observed execute request](agy-capability-inventory.md) has a string
`CommandLine` and two metadata fields in `rawInput`. The bridge accepts
optional `WaitMsBeforeAsync` (nonnegative integer milliseconds),
`NotificationTimeoutSeconds` (nonnegative integer) and `toolSummary` (string).
agy 1.6.2 adds `NotificationTimeoutSeconds` to a command it expects to run for
long, such as a test suite. An optional `Cwd` must be an absolute path string
that resolves inside the workspace or the session's private temporary
directory.

An `args` copy, if present, equals `rawInput`. A missing, empty, NUL-bearing or
over-8-KiB `CommandLine`, unknown keys, wrong types and invalid directories are
refused. Approved commands are provider work, not denials. Everything else is
rejected and counted in `restricted_denial_count`.

#### Background commands

agy 1.6.2 lists `IsDaemon` as an optional boolean. The bridge refuses
the field even when it is `false`
([#5113](https://github.com/sympoies/nils-cli/issues/5113)). The audit needs no
extra flag because `refused_field` already identifies `IsDaemon` without
retaining the value or command text.

**Measured on Linux with agy 1.6.7.** In a disposable
`agy acp --stdio --process-per-session` session, a test client approved one
local daemon. All tool events below carried the same call ID.

1. An `execute` `tool_call` arrived as `in_progress`, then a
   `tool_call_update` changed it to `pending`.
2. `session/request_permission` carried that pending call. Its `rawInput`
   contained `CommandLine`, `IsDaemon: true`, `WaitMsBeforeAsync` and
   `toolSummary`. After `allow_once`, a `tool_call_update` returned the
   status to `in_progress`.
3. After an assistant message and usage update, `session/prompt` returned
   `end_turn`. The daemon was still running as a process session leader.
   A second prompt over ACP also reached `end_turn` while it ran.
4. Only after the daemon exited did `tool_call_update` report `completed`.
   Two `agent_message_chunk` updates and a `usage_update` followed.

**Measured on Linux with a fake ACP provider and real children.** The
managed session stayed `working` when the provider sent `end_turn` with
the tool call open. With a synthetic `completed` update before `end_turn`,
it showed `waiting` while the child ran. Each case used a private tmux
socket and checked child exit independently with Linux pidfds.

| Operation | Result with a dedicated tmux pane cgroup |
| --- | --- |
| Stop or delete | Ended the children, including a separate process group, a new process session and a reparented session leader with or without inherited markers. |
| Delete if idle | Refused the open call with `session-status-unknown` and left the child running. After synthetic completion it ended the same kinds of children as delete. |
| Restart | Returned `session-not-resumable` and left the original session and children running. |

A separate Linux control simulated a survivor outside the pane cgroup. A helper
carried both runtime markers but was never a child of agy. Stop returned
success while it ran. Both delete paths retained the record and reported
`process-still-running`, with the PID, command name and
`session-marker/runtime-marker` boundary in `blocking_processes`. The
probe reaped the helper and removed the session.

**Inferred from the [turn tracker](../../src/agy/turn.rs).** An open call
at normal turn end closes input. A late completion cannot reopen it, and
the later message chunks lack a prompt ID to distinguish them from work on
a new turn.

**Inferred from macOS source, untested.** [Stop](../../src/runtime_teardown.rs)
signals the verified pane process group. [Delete](../../src/delete_recovery.rs)
also checks both runtime markers and can target
[marked orphans](../../src/delete_recovery/macos_orphans.rs) by audit token.
[Idle deletion](../../src/delete_recovery/idle/agy.rs)
additionally checks descendants captured before teardown. A daemon already
reparented outside the group with unreadable or absent markers can escape
all three checks.

Before approval, the bridge needs proof that foreground work has ended
while the daemon runs, and a way to attribute late updates across turns.
Both platforms need reliable ownership of detached processes so stop and
delete can terminate them or report the survivors instead of succeeding.

### Audit record

Every decision (approve or deny) appends one JSON line to a private file next
to the bridge socket: timestamp, session id, decision, reason code, refused
field, tool kind, and the SHA-256 of the command line. `tool_kind` is
`execute`, `read`, `edit`, `delete` or `move`, and `other` for any other kind.
When a request other than `edit`, `delete` or `move` is refused because of an input field,
`refused_field` is the name of that field, never its value. A name that is not
1 to 64 ASCII letters, digits or `_` is recorded as `invalid-name`. In every
other row it is null. The command text itself is never recorded because it may
carry arguments the operator did not intend to retain. The policy exists before
the ACP handshake, so a permission request during session setup is rejected and
recorded as reason `setup`.

The last denial in this file is shown as `last_denial` in
`agent-session list --format json` and `glance`, and as one line in the text
form of `glance`. It has `at` (time), `reason` and, when known, `kind` (tool
kind) and `refused_field`. It never holds command text, paths or file content.
A later approval does not clear it.

### Read approvals

agy reads files inside the workspace without a permission request. For
`read_file` on a path outside it, agy asks with kind `read`, and a rejection
ends the turn. The bridge approves the request with its single `allow_once`
option during the bound conversation's active turn when all of these hold:

- The tool `name` is `read_file`.
- `Path` is an absolute path without NUL, at most 8 KiB long (the command
  limit).
- Every other field is one of `StartLine`, `EndLine` and `ByteOffset`
  (nonnegative integers), `DocumentOptions` (exactly `ContentLayers`, a list of
  strings) and `ImageOptions` (exactly `MediaResolution`, a string).
- An `args` copy, if present, equals `rawInput`.

The path is not limited to the workspace. An approved command can already read
every file that the account can read, so a narrower read rule would protect
nothing and would only stop the author. Writes keep their path limit.

An approved read has the audit reason `autonomous-read`. A refusal uses
`unexpected-input`, `other-conversation` or `allow-option-ambiguous`.
`command_sha256` is the SHA-256 of the serialized `rawInput`. The path is never
recorded.

Observed with agy 1.6.4 in mode `default`: `{Path}`, `{Path, StartLine,
EndLine}`, `{Path, ByteOffset}`, `{Path, ImageOptions}` and `{Path,
DocumentOptions}`. agy adds `DocumentOptions` by itself for a PDF. `args` equals
`rawInput`, and `locations` repeats the path. A link inside the workspace that
points outside also asks. A relative or `~` path fails inside agy without a
request. In one session, a read under the system temporary directory did not
ask. agy also lists more members of the two options objects, and
`AudioOptions`, `SpreadsheetOptions` and `VideoOptions`. They were not observed
and stay refused.

### Write approvals

Owner-approved contract for slice N9
([#4398](https://github.com/sympoies/nils-cli/issues/4398)). The session
uses mode `default` and exposes no ACP client filesystem or terminal
capability. agy performs the write itself after the bridge selects its option.

A permission request of kind `edit`, `delete` or `move` is approved with the
request's single `allow_once` option only when all of these hold:

- `rawInput` has a string `Path`. For an `edit`, `write_file` also requires
  string `Content` and permits boolean `Overwrite` and `Append`, while
  `edit_file` requires either string `Target` and string `Replacement`, or a
  non-empty `Edits` list whose items have exactly those two strings. Other
  kinds use only `Path`.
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
`agent-session.agy-approval.v1` format. `tool_kind` is the request kind and
`command_sha256` is the SHA-256 of the serialized `rawInput`. File contents
and paths are never recorded. Execute approvals keep the
[command approval](#command-approval) rules.

Observed with agy 1.5.32 in mode `plan`: the first turn writes its plan
into agy's own state without a permission request. Once the plan is
accepted, the `write_file` (`{Path, Content}`) and `edit_file` (`{Path,
Target, Replacement}`) tools ask for kind `edit` with options `allow_once`
and `reject_once`. For several edits in one `edit_file` call, agy 1.6.2 in
mode `default` sends `{Path, Edits: [{Target, Replacement}]}`, one
location and one `content` diff per edit. To append with `write_file`, agy
1.6.4 adds a boolean `Append` to `{Path, Content}` (#5181). One path
outside the roots refuses the whole call. agy offers no file delete or
move tool; such work goes through `execute`. The resolution is checked
when the request arrives. A link that a concurrent command creates
afterwards is the same trust boundary as the `.agents/` snapshot below.

### Other tools that can ask

These are the tools that agy 1.6.4 names for itself. The rows for `run_command`
and for `write_file` and `edit_file` repeat the observations above. Each other
row is one or more observed calls with agy 1.6.4 in mode `default`, unless it
says otherwise. The bridge approves only what the rules above accept.

| Tool | Asks for permission | Bridge answer |
| --- | --- | --- |
| `run_command` | yes, kind `execute` | [Command approval](#command-approval) |
| `read_file` | outside the workspace, kind `read` | [Read approvals](#read-approvals) |
| `write_file`, `edit_file` | yes, kind `edit` | [Write approvals](#write-approvals) |
| `run_workflow` | yes, kind `other` | refused, `unexpected-input` |
| `search_web`, `define_subagent`, `invoke_subagent`, `schedule` | no | none |
| `ask_question` | no. It prints the question as text and its tool call stays `pending`. The turn had not ended after 55 seconds. | none ([#5182](https://github.com/sympoies/nils-cli/issues/5182)) |
| `manage_task`, `manage_subagents`, `send_message`, `swarm`, `update_steps` | not observed | assumption: refused if they ask, because no rule accepts them |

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

Admission is a snapshot taken at launch. An approved command can later
write a refused entry such as `.agents/hooks.json` into the checkout. The
operator rule is to restart the session after such a change; the bridge does
not re-scan per prompt. Names are compared exactly, so a case variant on a
case-insensitive filesystem is not recognised, and the temporary-directory
root is lexical and trusts the session's private `TMPDIR`.

## Owner shell execution

A running managed session advertises `agy_shell_v1` in its session capabilities.
[The dedicated shell route](serve-prompt-v1.md#managed-agy-shell-execution)
requires an explicit keyed owner request. The daemon runs the command locally.
The bridge verifies the launch, conversation, processes and workspace identity,
then reserves its idle state on a private control connection. The same mutex
admits a prompt or wake. Dropping the connection releases the reservation.
A closed bridge stays closed. ACP processing continues during execution.
No shell input enters ACP, the pane, model accounting or provider approvals.

## Conditional idle deletion

A bridge that publishes `agy_retire_v1` for its launch also grants this
reservation to `delete --if-idle`, without the workspace check: a cleanup may
have removed the workspace. The deletion keeps the connection open through
teardown and confirms just before it that the bridge is still reserved. Late
provider work closes a reserved bridge, so it refuses the deletion. See
[session lifecycle](../runbooks/session-lifecycle.md#retire-a-running-idle-session).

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

The bridge reports the denial count and exposes no approve/deny controls.
It decides every permission request itself, when the request arrives, under
the [approval policy](#approval-policy): the [command approval](#command-approval)
and, for N9, the [write approvals](#write-approvals).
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

A stopped interactive agy session can resume in place with
`agent-session resume`. To start a new managed session for that conversation,
use `agent-session start --agent agy --resume <provider-conversation-id>`
or authenticated [serve resume](serve-session-create-v1.md). Archived
conversations also support [History resume](serve-history-v1.md).
Restart, resume-move and automatic resume stay refused.

In-place `clear` is admitted on runtimes
that publish the `agy_clear_v1` capability: the bridge starts the new
conversation with a second `session/new` on the live connection, each
attempt under its own request-id block, and a failed attempt's late frames
— its answers and the updates for the conversation it created — are
dropped before the mode checks and the tracker. This includes replies
split across the start of another clear or a login reload.

After confirming the switch, the bridge sends `session/close` for the
previous conversation. It keeps the transcript and does not wait for a
reply. A refused or unanswered close leaves the new conversation usable,
but the old worker may remain and prevent proof of worker exit during a
later login replacement.

A refused clear leaves the original conversation in service. If a timed-out
`session/new` later succeeds, the bridge asks agy to close the abandoned
conversation once, without waiting for a reply. An in-progress retry can
claim that conversation before the close goes out. The bridge never closes
the served conversation or the retry's conversation in response to a late
answer. An error reply creates no conversation to close.

Resume loads the conversation the prior launch published, and only after it proves that
launch's bridge and provider stopped. Resume stays same-host, with exact
IDs throughout.

Fresh resume accepts a canonical, non-nil UUID. It checks all matching
managed records under their source locks and the private archive for the
same stable History ID. Archiving already requires verified termination.
The original canonical cwd, launch home and account selection must agree
across sources. The archive records the host default or the exact nickname.
An unknown selection cannot authorize a load. A default launch requires
the same host home. A named launch must still resolve to its isolated home
under the configured account root, even if the host home has changed.
If the host home now points at that isolated home, admission refuses the
account mismatch. A named launch repeats the access-only and usage checks.
These checks establish the local launch binding. ACP does not attest a remote user identity.

History opens only the bound transcript beneath that home. A bare UUID,
a transcript alone or a caller-supplied account cannot authorize a load.
The launcher stages the requested ID separately until it can publish the
verified conversation and this launch's processes together. No resume
sends a bootstrap prompt or falls back to `session/new`.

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
and the `default` mode, which agy does not persist, before readiness.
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
| ACP spans turns, returns a bindable identity, and preserves the verified launch mode across launch and resume. Determine the supported read-only authentication-status surface. | Withhold launch if the mode cannot be proved. Withhold operations requiring account identity if it cannot be proved. |
| ACP provides attributable input evidence and a correlated terminal outcome, including on cancellation. Verify whether the response proves full idle or requires a bound hook. | Withhold send, interrupt or idle admission as affected. |
| A woken recipient can invoke the authorized inbox reader under the approval policy. | Keep wakes deferred. |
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
| N3 Launch and identity | L | Bind one bridge and child to the managed incarnation. Refuse missing policy, invalid peer or runtime binding, and unproved teardown. Verify read-only attach metadata and input refusal, serve reconnect, and bounded buffering. | Run `agent-session start --agent agy`, check its read-only pane and identity, reconnect serve, and verify teardown. |
| N4 Idle, completion and interrupt | M | Correlate work, denial counts and terminal events. Cancel only the active turn and return the typed interrupt refusals. Missing evidence, transport loss, or background activity keeps admission closed. | Observe working and idle through `activity status`. Trigger a denial, interrupt an active turn, and observe its terminal result. |
| N5 Guarded send | M | Dispatch one eligible text prompt. Busy, identity drift and a possible write followed by timeout preserve guard, claim and receipt semantics. | Send a harmless prompt and verify receipts and refusal while another turn runs. |
| N6 Mailbox wake | M | Send one body-free wake per eligible generation to the exact idle recipient. Busy defers, and ambiguity retains the claim. | Deliver a test message, observe wake, and have the recipient read its inbox. |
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
| N3 Launch and identity | 1, 2, 3, 6, 7 | Row 6 (mode not persisted): the mode is re-applied and re-verified at every launch. Row 7 (identity not supported): account identity stays unknown and operations requiring a verified identity are refused. |
| N4 Idle, completion and interrupt | 3, 4, 5 | Row 5 (idle unknown beyond the prompt response): the response is the only idle proof, so missing or unattributable evidence closes admission. Row 3 is supported with gaps (no turn or message id): correlate by request and session. |
| N5 Guarded send | 3, 5, 9 | Row 9 (writer lock not supported): the provider loses a second writer's turn, so the bridge loop is the only writer and a concurrent sender is refused busy. Row 5 (idle unknown): a turn opens only while the bridge proves idle. |
| N6 Mailbox wake | 3, 5, 9, 10 | Row 10 (supported per call): each inbox read needs a fresh `allow_once` and there is no persistent allow over ACP. Rows 5 and 9: the wake defers while the recipient is busy or uncertain and rides the single-writer path. |
| N7 Transcript read | 8 | Row 8 is supported for append-only persistence, row types, identity and offsets, but partial write and compaction are unobserved: projection that depends on them is withheld and incomplete tails stay outside the cursor. |
| N8 Resume | 2, 6, 9 | Row 2 (load supported): admitted for a stopped managed session or its verified archive. Row 9 (writer lock not supported by agy): agent-session enforces a cross-process writer lock instead. Row 6 (mode not persisted): mode is re-applied after load. Restart, resume-move and automatic resume stay withheld; in-place clear is admitted separately under the `agy_clear_v1` capability. |
| N9 write-capable permission handling | 3, 6, 10 | Row 6 (mode not persisted) and row 10 (no persistent allow over ACP) still hold: the mode stays `default`, and each write is approved once, per request, under the [write approval](#write-approvals) path rules. |
