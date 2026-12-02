# Antigravity CLI provider design

This is phase 1 of [#4365](https://github.com/sympoies/nils-cli/issues/4365).
The target is a managed `agent-session start --provider agy` session with the
existing send, mailbox wake, activity, conversation, and resume interfaces.

## Control surface

Use one long-lived `agy acp` stdio subprocess per managed runtime. Its
`initialize` and `session/new` replies give the controller a protocol version
and an explicit ACP session ID. Record the verified provider conversation
identity in the existing resume binding, separate from the managed session
ID. Bind the controller to the launch incarnation, workspace, and configured
provider state root. Keep the ACP connection with the managed
runtime so separate CLI invocations can reuse it through the existing session
control path. Follow the [single-writer rule](session-runtime-v1.md#single-writer-rule)
and the structured runtime pattern in [the Codex controller](../../src/codex_app_server.rs).
Reuse managed launch, locking, and runtime teardown where their contracts fit.
The adapter owns ACP framing and method translation.

The help-only probe used agy 1.5.22 in an isolated home. Root help showed
interactive start, explicit-ID resume via `--conversation`, and multi-turn
NDJSON input under print mode. ACP help showed stdio JSON-RPC, state-directory
options, and `--sandbox`. Conversation help showed `list`, `clean`, and
`compact`; list help showed size/age sorting and a limit. These probes establish
the command surface. [Google's CLI command reference](https://antigravity.google/docs/cli/reference)
and [ACP guide](https://antigravity.google/docs/cli/acp).

ACP gives the controller request correlation and a permission channel.
Interactive tmux would require version-specific composer, readiness,
approval, and output parsing. Print-mode stream-json gives structured results,
but its documented headless permission policy depends on effective settings
and can soft-deny a tool while the run reports success. Use ACP for all managed
input, including the optional initial prompt after binding and readiness.
Keep interactive `--conversation <id>` as an operator-facing identity parity
check after the managed writer has exited. [Headless mode](https://antigravity.google/docs/cli/headless).

## Console session surfaces

Expose a server-derived `terminal` capability on each managed session summary
and detail record with values `"attachable"` and `"none"`. An ACP-managed agy
session reports `terminal: "none"`. Consumers can hide the terminal view and
key bar and use the conversation view for normalized history, guarded send,
and turn state. [Serve session observation](serve-observation-v1.md).

For a session with `terminal: "none"`, the authorized
`GET /sessions/{id}/attach` path returns `409 session-terminal-unavailable`
in the existing error envelope before the WebSocket upgrade or pane lookup.
The capability describes whether the runtime offers a terminal surface.
Attach still verifies the current runtime and terminal liveness for
`"attachable"` sessions. [Serve terminal transport](serve-terminal-v1.md#terminal-input-and-attach).

A tmux-hosted ACP bridge is a possible later follow-up outside the initial
slices. It could render output for operators and reuse the attach route.
Advertise `"attachable"` only when the bridge is bound to the managed runtime.
Any future bridge input would use the same guarded ACP writer.

## Restricted launch, guarded send, and mailbox wake

Admit only a verified read-only profile initially. Require a sandbox plus
effective restrictions on file writes, shell execution, and external tools.
Pin and verify the effective policy before submitting any prompt and after a
resume. Check which settings, hooks, plugins, or permission rules the provider
loads from its home and workspace. Use a controlled provider profile and refuse
launch when inherited settings can bypass the restriction. A sandbox flag or
a mode label alone gives insufficient evidence. Supply no client filesystem,
terminal, or MCP capabilities in the initial profile. Reject ACP permission
requests using the protocol's reject or cancellation outcome and project
attention through the existing activity contract as appropriate. Write-capable
and auto-approve modes require separate evidence of enforceable guards.
[ACP tool calls and permissions](https://agentclientprotocol.com/protocol/v1/tool-calls).

Keep the [send contract](send-v1.md) and its result and refusal shapes. Reuse
[the send entry point](../../src/send.rs), its [admission and claim machinery](../../src/send_guard.rs),
and the existing attempt receipts. A supported text submission with logical
Enter maps to one `session/prompt` for the bound session. Provider commands and
terminal-only input use the established unsupported-input refusals. In the
absence of a separately writable composer, the controller must prove it has no
staged or pending input before satisfying an empty-composer guard. Recheck the
runtime, provider ID, idle evidence, and outstanding input under the existing
fence immediately before dispatch. A local write to stdio gives insufficient
submission evidence. Require a provider observation attributable to the exact
request and input within the existing budget. After an uncertain write or
timeout, preserve the consumed claim and report an unconfirmed outcome.

Route wakes from [mailbox dispatch](../../src/serve/terminal_notification/mailbox_dispatch.rs)
through the same guarded ACP send. Reuse the existing recipient-incarnation
check, coalescing, generation and receipt policies, and
[body-free reminder](../../src/coordination/notification_notice.rs).
Defer while the recipient is busy, needs input, or has uncertain readiness.
After an ambiguous dispatch, reconcile the claimed generation using its
receipt. A wake conveys that mail is available, and mailbox reads still use
the normal recipient-authorized mailbox commands. Confirm an inbox read path
within the restricted profile before enabling wakes. If needed, constrain any
helper execution to the existing trusted executable and exact recipient-scoped
read operation. Keep arbitrary shell execution disabled. [Mailbox notification
contract](coordination-mailbox-v1.md#notification-ownership).

## Idle and turn completion

Project ACP observations into the existing [turn-state contract](../turn-state-contract.md)
and [state view](../../src/activity/state_view.rs). A ready, restricted session
with confirmed initial idle and no pending input can accept a turn. Record
in-flight work when dispatch claims the runtime. Correlate `session/update`
and permission traffic by session and launch, and the final `session/prompt`
response by request ID. A matching terminal response ends the foreground
turn and supplies its outcome. Cancellation, refusal, exhaustion, and errors
keep their outcome distinct from normal completion. Quiet output, an
individual tool result, and subprocess exit supply no completion proof.
[ACP prompt turn](https://agentclientprotocol.com/protocol/v1/prompt-turn).

Record a bound ACP `session/request_permission` as `attention_requested` before
sending the restricted-policy response. The public turn view projects
`phase: "needs_input"`, `current_turn.attention.kind: "approval"`, and the
pending count. Keep request IDs and tool details private. Clear attention only
on a correlated resolution or terminal event for that turn. While permission
is pending, guarded send returns `agent-blocked` and mailbox wake defers.
The initial Console shows pending permission status. The restricted
controller resolves requests by rejection or cancellation.

Google documents `SessionStart` and `Stop` hooks. `PostInvocation` is scoped
to a model invocation. A correlated `Stop` with `fullyIdle: true` can establish
quiescence if ACP can return while background work remains. Turn completion
and admission of another prompt are separate checks. Validate whether the
ACP response alone proves quiescence on the supported build. If it cannot,
require the correlated idle signal before another send or wake. A hook ingress
must bind the event to the current runtime, conversation and turn using the
existing [provider activity adapter](../../src/activity/provider.rs), and
project allowlisted metadata only. Missing, stale, mismatched, or ambiguous
evidence leaves admission closed. [Antigravity hooks](https://antigravity.google/docs/hooks#stop).

## Transcript and resume

Google documents the CLI transcript at
`<app_data_dir>/brain/<conversationId>/.system_generated/logs/transcript.jsonl`.
Resolve exactly that relative path under the state root recorded for the
launch, using a validated provider ID. Treat any hook-supplied path as a
consistency check against that binding. Reuse the existing
[bounded file reading and continuity checks](../../src/provider_prompt.rs)
and [history projection](../../src/provider_history.rs). Keep the read beneath
the trusted root, reject symlink escapes and non-regular files, and bound bytes,
records, and time. Handle incomplete tail rows without advancing past them.
On replacement or truncation, invalidate the old cursor through the existing
history contract. Restrict discovery to bound sessions. [Antigravity hooks and
transcript path](https://antigravity.google/docs/hooks#input-and-output-contract).

Translate supported rows into the existing conversation frames and history
pages, preserving roles, stable row identity, and cursor order. The agy parser
decodes provider rows for the existing
[message projection and paging](../../src/provider_history/messages.rs).
Consumers receive the same frame schema used for Claude and Codex. Omit internal
rows and unverified tool or wake rows from user messages. Transcript content
belongs in the authorized history response only. Logs, errors, traces and
activity carry bounded categories and counts without transcript text, raw ACP
or hook payloads, or local paths. [Serve history](serve-history-v1.md).

Map a resume to the exact conversation ID that the interactive CLI takes as
`--conversation <id>`. In the managed ACP runtime, negotiate `loadSession`
and pass the verified ACP session ID for that conversation to `session/load`
with the bound work directory. Equality of both IDs is an assumption until
verified. Reuse [resume admission and conversation locks](../../src/start_resume.rs)
to prove the old writer stopped before starting another. Check the configured
provider profile, exact identity and restricted policy before ready. History
replay during load is neither new input nor completion. Refuse if loading is
unsupported, the mapping is missing or ambiguous, or the source is still live.
Never select the latest conversation through `--continue`. Initial resume is
same-host and same-profile. [ACP session setup](https://agentclientprotocol.com/protocol/v1/session-setup).

## Capability inventory gates

The separate capability inventory is an input to each affected implementation
slice. Help output confirms command availability. The following assumptions
remain open until the inventory and a disposable-session smoke verify them.

| Assumption to verify | Gate if unresolved |
| --- | --- |
| ACP can stay alive across turns in a restricted profile. The effective sandbox, mode, tool permissions, and loaded settings are observable and enforceable, including on resume. | Withhold provider admission. |
| ACP provides attributable input evidence and can report permissions and terminal outcomes for the current prompt. Determine whether hooks fire in ACP, what identifies the active turn, and whether the final reply implies full idle or needs `Stop.fullyIdle`. | Withhold the affected send, wake, or idle behavior. |
| A wake recipient can call the authorized inbox reader under the restricted policy. | Keep wakes deferred. |
| The documented transcript layout also applies to ACP. Establish row types, content fields, stable identity and offset behavior on append, interrupted writes, and compaction. | Withhold transcript projection. |
| ACP load is advertised and reopens the same persisted conversation that `--conversation` selects, with a stable ID or a verifiable mapping. Verify how an existing writer is detected. | Withhold resume. |

## Implementation slices and verification

Sizes are relative PR estimates. Keep unfinished operations gated as the
slices land. Guarded send and mailbox wake share the fail-closed readiness
predicate with the activity slice.

| Slice | Size | Fake-provider assertion | Manual smoke on real agy |
| --- | --- | --- | --- |
| Launch and identity | M | Managed start binds only a valid ACP ID to the right incarnation and refuses an unavailable or unverified restricted profile. Session metadata reports `terminal: "none"` and attach returns `409 session-terminal-unavailable` before upgrade. | Start a disposable restricted session, verify identity, capability and attach refusal, then stop it. |
| Guarded send | M | An admitted prompt is submitted once. Busy, attention, identity drift, and post-write timeout preserve existing guard and claim semantics. | Send a harmless prompt and verify the attempt receipt and guard response during a turn. |
| Mailbox wake | M | One eligible generation wakes the exact idle recipient without message text. Busy defers and ambiguous submission retains its claim. | Deliver synthetic mail, observe a wake, then verify the recipient can read its inbox under the restricted profile. |
| Idle and completion | M | Correlate ready, working, approval-pending and terminal events. Pending approval projects `needs_input`, refuses send, and defers wake. Stale or missing evidence, transport loss, and background activity never authorize an early send. | Observe working and idle with `activity status`, and pending permission in the activity stream during a disposable turn. |
| Transcript read | L | Synthetic agy rows yield the existing frames and paging. Wrong identity, unsafe paths, partial or replaced files, and privacy canaries exercise the existing reader boundary. | Render a synthetic two-turn conversation through the existing history reader and inspect diagnostic categories for privacy. |
| Resume | M | Load the exact conversation once after the old runtime stops. Reject a live writer, missing capability, and identity mismatch. Replayed updates do not create a new turn. | Stop and resume the disposable session, verify continuity and explicit-ID parity, then stop the new writer. |
| Optional tmux-hosted ACP bridge | Deferred | Outside the initial slices. A future bridge would verify the live attachment binding and keep ACP as the sole writer. | Future follow-up. |

Automated tests use a fake stdio provider, synthetic conversation rows, and
isolated state. Each implementation PR records the real CLI version, the
scoped smoke steps, and sanitized observed outcomes in addition to fixture
results. The design PR uses repository documentation checks.
