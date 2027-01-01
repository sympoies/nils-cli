# Session runtime v1

Direction record for [#3585](https://github.com/sympoies/nils-cli/issues/3585),
the structured session runtime spike. This document states the direction and
the requirements later work follows, including
[#3582](https://github.com/sympoies/nils-cli/issues/3582),
[#3583](https://github.com/sympoies/nils-cli/issues/3583) and
[#3584](https://github.com/sympoies/nils-cli/issues/3584). The broader runtime
direction remains a proposal and does not claim that a released daemon behaves
this way. The [Claude permission answers](#claude-permission-answers-3687)
section describes an implemented path with its own stated evidence and limits.
The existing turn signals stay owned by
[Turn state contract](../turn-state-contract.md), and terminal input and attach
stay owned by [Serve terminal transport v1](serve-terminal-v1.md).

## Evidence basis

Provider facts in this document come from the #3585 spike, read and measured
on 2026-11-12 against Claude Code 2.1.317, the Claude Agent SDK 0.3.322 and
`codex-cli` 0.162.1. They are pinned to those versions; the provider signals
are not a stable contract. Statements are labeled where it matters:

- **[F]** fact: measured in the spike or quoted from the provider's documents.
- **[I]** inference: reasoned from facts, including from the absence of a
  documented feature.
- **[N]** not measured.

Unlabeled sentences are requirements or decisions, not provider claims.

## Direction

The target is hybrid. Wherever a provider offers an official structured source,
`agent-session` reads it instead of inferring state from the screen, a pane
quiet window or a hook-only heuristic. A human can still take over any
session in the real provider terminal UI.

| Provider | Session runtime | Structured sources | Takeover and live view |
| --- | --- | --- | --- |
| Codex | `codex app-server` owns the thread | JSON-RPC turn, interrupt, steer and approval requests | Codex TUI attached to the same app-server |
| Claude | Claude TUI in tmux (option C) | `claude agents --json` state, hook events, transcript | The tmux pane itself |

The Codex row is **[F]** from the generated app-server protocol schema and one
real-turn probe (n=1: start, turn, restart, resume, fork). Attaching the Codex
TUI with `--remote` is **[F]** from the CLI help only; the spike did **[N]**
exercise it.

Maintainer decision, 2026-11-12, recorded on #3585: option C for Claude.
Options evaluated in the spike (comment on #3585):

- **Full Claude Agent SDK runtime (option A): not adopted** as a default.
  It gives structured turn, interrupt and approval signals **[F]**, but Claude
  offers no supported way to attach a live terminal UI to an SDK or
  stream-json session **[I]**: none was found in the provider documents and
  package read in the spike, two long documentation pages of which were read
  only in part.
- **Mode-switch hybrid (option B): possible later opt-in, not scheduled.** A
  switch between an SDK process and the terminal UI costs a few seconds and
  loses runtime state such as the permission mode. It could return as an
  opt-in runtime for unattended sessions.
- **TUI plus structured sources (option C): decided for Claude.** It keeps the
  live view and replaces heuristics with official signals.

## Requirements

Each requirement uses RFC 2119 terms.

1. **Takeover.** A session MUST remain takeoverable in the real provider
   terminal UI. A runtime that cannot show a live terminal view MUST be an
   explicit per-session opt-in and MUST NOT be the default for a session that
   needs a live view.
2. **Structured first.** State, approval and completion detection MUST use an
   official provider signal where one exists. A screen or timing heuristic MAY
   remain only where no official signal exists, and the provider evidence
   document MUST name it. When a structured source replaces a heuristic, the
   same change deletes the heuristic; the two are not kept side by side.
3. **Single writer.** At most one writer MAY drive a provider session id at any
   time. A writer is a provider process that owns the session's live
   conversation state and can append to it: a terminal UI process, or a
   stream-json or SDK host process. Clients of a process that already is the
   writer are views of it, not writers: a Codex TUI attached to the app-server
   and control-channel prompts to the same thread are clients of the
   app-server, which is the single writer. Serialization of turns from the TUI
   and control-channel clients is **[N] not measured**; it is an architectural
   expectation, not an established spike result.
4. **Provider environment.** A process spawned by a runtime MUST receive an
   explicitly built environment. It MUST NOT inherit API-key style credentials
   or endpoint overrides unless the session is configured for API billing, and
   the billing mode MUST be recorded. Provider precedence puts such variables
   above a subscription login, so an inherited key silently changes billing.
5. **Credentials and terms.** A runtime MUST use only logins the operator owns,
   through the provider's own login store. It MUST NOT collect, copy or
   intermediate subscription credentials, and MUST NOT offer subscription
   login or limits to other users.
6. **Switch state.** State that does not survive a writer switch MUST be
   re-declared by the new writer. A writer MUST NOT release a session while an
   approval is pending without surfacing it, because pending approvals are
   cancelled when the writer's input closes.

## Single-writer rule

The spike measured, once (n=1, Claude Code 2.1.317, **[F]**), that Claude
provides no session lock: a stream-json resume succeeded while a terminal UI
held the same session open, the terminal UI did not see the stream-json turn
(its own answer denied it; the stream-json side was not asked), and the later
stream-json resume followed the terminal UI's branch, so the stream-json turn
left the effective context. One run does not bound how often or how silently
this happens, so the rule below is a requirement, not a tuned mitigation. The
runtime therefore owns it:

| Part | Requirement |
| --- | --- |
| Lease | One ownership lease per provider session id, in a durable per-session record owned by `agent-session` (its exact location is an open question). It names the writer kind and process. |
| Acquire | Before any resume or attach, check the lease and the provider's live-process listing for the session id. Refuse when another writer holds it. |
| Handoff | An explicit command: stop the current writer, verify its process has exited, release the lease, then start the next writer. |
| Notification | The lease record notes the handoff. The outgoing writer learns by its own exit; the incoming writer by acquiring the lease. |
| Codex | The app-server is the writer for its running threads. The TUI and control-channel clients attach to that process as views; no separate process resumes a copy of a running thread. |

Stale leases after a crash and the exact lease location are open questions
below.

## Provider signal map

This map is current evidence for the pinned versions above. It is not a
contract until implemented and tested. Basis per cell:

- Claude turn state, approval request and approval answer: **[F]**, measured
  on one tmux session per signal (n=1; the hook decision allow and deny once
  each).
- Claude interrupt by keystroke (observed through `agents --json`, n=1) and
  Claude input, images and model switching by keystrokes and file references:
  the interrupt is **[F]**; that no structured channel exists for the rest is
  **[I]**.
- Codex cells: **[F]** from the schema; turn lifecycle, resume and fork from
  the one probe; interrupt, steer and approval answers **[N]** exercised.

| Need | Claude (TUI in tmux) | Codex (app-server) |
| --- | --- | --- |
| Turn state | `claude agents --json` `state` (`working`, `blocked`, `done`, `failed`, `stopped`) when present, else `status` (`idle`, `busy`, `waiting`), and `waitingFor`. An exact qualifying `Stop` can settle with structured idle or project inferred idle after 300 seconds. | `turn/started`, `turn/completed` notifications |
| Approval request | `PermissionRequest` bound to `PreToolUse` by turn, tool name and input digest. See [permission evidence](#claude-permission-evidence-5218) for continued work. | Server requests with JSON-RPC ids |
| Approval answer | Hook decision, while the terminal dialog stays visible | JSON-RPC response |
| Interrupt | Keystroke, observed through `agents --json` | `turn/interrupt` |
| Input and images | Keystrokes and file references | `turn/start` input items |
| Resume and fork | `claude --resume`, `--fork-session` | `thread/resume`, `thread/fork` (a thread needs one turn first) |

Hook signals as implemented by
[#3591](https://github.com/sympoies/nils-cli/issues/3591), under the
[Turn state contract](../turn-state-contract.md):

- **Stop completion.** A qualifying current-turn `Stop` needs fresh structured
  idle from the same runtime and accepted revision. No quiet timer completes
  it. Busy, blocked or unavailable state leaves it pending; later accepted
  work or a parallel/reentrant Stop invalidates earlier evidence. The payload
  alone cannot prove no concurrent hook will continue. `StopFailure` and
  `idle_prompt` still complete immediately.
- **Approval correlation.** `PermissionRequest` carries `tool_name` and the
  call's `tool_input` but no call id **[F]**. It is bound to the open
  `PreToolUse` call of the same turn with the same tool name and input digest
  when exactly one matches, and then cleared by that call's `PostToolUse`,
  `PostToolUseFailure` or `PermissionDenied`. A continued denial can also
  supply an exact error result as described below. Unbound requests remain
  conservative. The tool name is recorded and the input is omitted.
- **Interrupt.** [Claude Code 2.1.335 and later](https://code.claude.com/docs/en/hooks#interrupt)
  report a manual denial that ends the turn or Escape. A matching Interrupt
  clears approvals. Subsequent idle evidence confirms the interrupted outcome
  under the [turn state contract](../turn-state-contract.md).
- **Explicit hook answers.** Staging step 3 is implemented by #3687. A live
  synchronous hook accepts one owner answer bound to its fresh request id and
  projected tool-call id. See the [answer contract](#claude-permission-answers-3687).
- **Without hooks.** A session whose managed hooks are absent or incomplete
  uses structured state observations without inferring completion from
  generic idle alone; approvals stay conservative, and `activity doctor`
  reports the missing events.

### Claude permission evidence (#5218)

In an isolated Claude Code 2.1.354 probe with a loopback model, `PreToolUse`
preceded [PermissionRequest](https://code.claude.com/docs/en/hooks#permissionrequest).
Approving a 65-second command emitted no answer hook. The next matching
hook was `PostToolUse` at the end. The [session listing](https://code.claude.com/docs/en/agent-view#list-sessions-as-json)
reported `waiting` with `waitingFor: "permission prompt"` at the dialog and
`busy` two seconds after approval.

- **Display.** With a single exact approval, a fresh `claude_agents_busy`
  observation after the request at the same runtime and activity revision
  projects `working` with source `console_observation`. An observed permission
  prompt keeps `needs_input`. The observer must be running to supply samples.
  Busy describes the session and cannot identify a decision or authorize a
  send. The view retains `current_turn.attention`, the hook clock and revision.
  The controller and guarded sends still see the pending request.
- **Continued denial or timeout.** No with feedback continued the same turn
  in the probe without an Interrupt or a result hook for the denied call.
  Claude wrote a primary `tool_result` with `is_error: true`. On subsequent
  main-thread tool progress, the reducer checks the last 64 KiB of the
  session's primary transcript for a complete error result matching the
  conversation, prompt and bound call. It retires only that call and its
  approval. A late write can be seen on a later hook. Missing, ambiguous or
  out-of-window evidence leaves the request in place. Neither elapsed time,
  parallel progress nor subagent activity proves a dialog has closed.
  The existing turn-end rules still apply.

## Staging

Order only; each step is its own issue.

1. Claude structured activity state and hook correlation are implemented
   (#3590, #3607, #3591 and #3592). Activity pane fallback and elapsed-time
   Stop completion are removed. The [inventory](#claude-rule-inventory-for-3592)
   names the retained rules that have no structured equivalent.
2. Single-writer lease, handoff command and pre-attach liveness check.
3. Approval answers through the `PermissionRequest` hook with id correlation
   are implemented (#3687). Claude Code 2.1.317 uses hook-only answers;
   known versions outside that audit use guarded dialog keys (#3718).
   Ordinary composer/send guards remain.
4. Codex slices #3582, #3583 and #3584 under this document.

Not scheduled: an opt-in unattended stream-json runtime (option B). It would
need its own maintainer decision and would reuse the single-writer rule.

## Open questions

- Agent view is a provider research preview. This integration requires Claude
  Code 2.1.317 or newer (audited at 2.1.317). Missing or older binaries and
  unavailable/unknown listings project unknown with a fixed diagnostic reason,
  without pane fallback. Future provider changes still need auditing.
- The #3686 audit below found no documented exact interactive interrupt or
  manual-denial outcome. What future provider contract could expose one with
  stable turn correlation and a bounded publication delay? The current runtime
  projects unknown instead of inferring a cause from elapsed idle time.
- Each `claude agents --json` call took about a third of a second. What polling
  cadence, or event source, keeps cost acceptable across many sessions?
- Can `claude --bg` sessions with `attach` be a better live-view base, given
  that the provider CLI has no command to send input to them?
- Where does the lease live, and how is a stale lease detected after a crash?
- For Codex, how do a separate TUI process and the app-server behave on the
  same stopped thread, and how is remote attach authenticated?
- Should an unattended runtime depend on the provider SDK package or speak the
  provider stdio protocol directly? No stability promise was found for the raw
  wire format.
- Subscription terms describe "ordinary, individual usage". Revisit this
  document if the provider terms or credit rules change.

## Claude rule inventory for #3592

This inventory was approved before production deletions. It records the
implemented removals and the retained requirements.
Matching uses `sessionId` in the session's provider configuration directory;
`state` decides when present, otherwise `status` decides.

| Existing rule and owner | Structured replacement or retained requirement | Action |
| --- | --- | --- |
| `shadow::classify`: `claude_working_indicator` (`esc to interrupt`, current Running tool) | `state=working` or `status=busy`; `UserPromptSubmit` starts a turn and `PreToolUse` supplies progress. | Removed Claude working screen arm and Running-tool helper. |
| `claude_prompt_visible` (last three rows) | `state=done/failed/stopped` or `status=idle` supplies idleness; primary `SessionStart(startup/resume)` supplies initial readiness. Idle alone does not identify a completed turn. | Removed screen idle/prompt arm. |
| `claude_permission_form` (proceed/allow text) | `state=blocked` or `status=waiting`, with `waitingFor=permission prompt`, supplies approval-wait observation. `PermissionRequest` records attention; matched `PostToolUse`/`PostToolUseFailure` resolves its tool call. | Removed activity dialog detection; retain hook correlation and conservative attention where resolution is unproven. |
| `claude_interrupt_marker`, empty composer, latest-marker/current-viewport/Running-tool guards | `state=stopped` describes a stopped background session; interactive `status=idle` cannot identify an interrupt. Claude Code 2.1.317 emitted no hook on manual denial or interrupt (#3599). | Removed screen marker and composer/history guards. Keep a fixed unknown outcome for an unmatched open turn; generic idle does not prove an outcome. |
| `project_interrupt_uncertainty`/`interrupt_since`: two samples at least 15 seconds apart | Claude Code 2.1.317 exposes no documented exact interactive interrupt/manual-denial outcome; generic idle cannot identify the cause. | Removed Claude from this inference and its timer accumulation. First fresh runtime/revision-bound structured idle over an open turn projects `unknown` with `claude_turn_outcome_unknown`, including pending approval. Codex retains its separate marker/timer behavior. |
| `claude_completion`: one-second post-Stop window | Same-runtime, same-revision structured idle plus the qualifying current-turn Stop can confirm idleness without a quiet timer. `StopFailure` and `Notification(idle_prompt)` already complete immediately. Raw Stop cannot prove other hooks will not continue. | Removed timer completion and deadline-driven wakeups. The current [turn-state contract](../turn-state-contract.md#normalized-turn-event) describes the separate quiet projection for a qualifying Stop. |
| Structured-reader failure falling through to Claude screen arms | No structured state is available; missing binary, timeout, malformed/unknown entry or unmatched identity does not justify pane inference. | Removed Claude pane fallback; project unknown with an unavailable diagnostic while preserving durable hook state. No fallback switch. |
| Claude approval keystrokes and approval-dialog screen admission | On Claude Code 2.1.317, the live `PermissionRequest` hook owns one fresh request id, bound to the exact current-turn `PreToolUse` call. | The audited version refuses terminal answers. Known versions outside the audit admit one guarded dialog key with a typed reason; an unreadable version refuses retryably. The screen guard authorizes input only, never activity or completion. |
| `send_submit`/`composer` and send guards: editor boundaries, drafts, pasted/queued text, dialog exclusion, Enter readback | Neither listing nor hooks reveal editor contents, cursor position, exact submitted bytes, or whether Enter answers a dialog. `SessionStart` supplies initial readiness only. | Still required for safe terminal input; retain checks/tests. They do not determine activity completion. |
| Terminal authentication-pattern detection | `StopFailure.error=authentication_failed` covers emitted failures, but generic structured state does not identify an unreported terminal authentication incident. | Still required for terminal-only incidents under the separate health/recovery contract; retain bounded recognition. |

Manual denial remains a hook-correlation gap: no result hook proves which
approval was denied. Generic idle must not silently resolve exact attention or
invent tool success. The structured waiting observation and durable hook
attention remain distinguishable. This inventory claims no new live probe.

## Claude interrupt and denial audit (#3686)

Audited 2026-11-14 against **Claude Code 2.1.317**. Findings were posted
[before production edits](https://github.com/sympoies/nils-cli/issues/3686#issuecomment-6868576668).

- **[F, documented]** The [listing contract](https://code.claude.com/docs/en/agent-view#list-sessions-as-json)
  assigns `state` to background sessions and `status` to live processes.
  Background `stopped` includes process termination; it is not an interactive
  turn outcome. Interactive idle alone cannot classify completion or its cause.
- **[F, documented]** [Stop](https://code.claude.com/docs/en/hooks#stop)
  excludes user interrupts; [PermissionDenied](https://code.claude.com/docs/en/hooks#permissiondenied)
  excludes manual dialog denial. `PostToolUseFailure.is_interrupt` describes
  an abort delivered to that hook; cancelling a running tool does not fire it.
- **[F, static binary audit; undocumented internals]** The installed binary
  constructs transcript records with `toolDenialKind`, `toolDenialEndsTurn`
  and `interruptedByShutdown`. Its synthetic result path also assigns
  `user-rejected` to a general `user_interrupted` abort. Other `interrupted`
  records cover ending a turn to deliver new input. These names alone do not
  establish a distinct manual denial or user interrupt. Prose marker matching
  would be another heuristic; no such reader is added.
- **[I]** None of the documented sources audited here provides an unambiguous,
  current-turn outcome for these two interactive actions. The issue’s no-signal
  branch therefore applies: unknown with a fixed diagnostic, without waiting
  for a second idle sample. A long genuine idle gets the same honest uncertainty,
  never a suspected-interrupt diagnosis.
- **[F, disposable probe]** An empty isolated configuration returned an empty
  listing in 257 ms (n=1). A disposable TUI attempt reached login selection
  and ended without authentication or a model turn. No managed session was
  queried or driven.
- **[N]** Actual interrupt/denial-to-listing delay, transcript publication delay
  and exact undocumented-field classification were not measured. The provider
  documents asynchronous transcript writes without a publication bound.
  A disposable post-release live check remains tester-owned.

The projection is presentation only. It preserves the current turn, attention,
revision, progress timestamps and last outcome; it does not persist unknown or
clear an approval. Fresh idle applies only to the same runtime and accepted
revision. A later qualifying Stop still needs fresh post-Stop idle, while
StopFailure and idle_prompt retain their existing terminal behavior. No grace
period or additional outcome timer is used. The regular sampler cadence remains
15 seconds; this is observation scheduling, not evidence of an interrupt.

Public behavior change: Claude no longer emits `diagnostic.reason:
interrupted_suspected`; unmatched open idle now emits
`claude_turn_outcome_unknown`. The former code remains available for Codex.
The local shadow cache omits `interrupt_since` for newly sampled Claude state;
that optional member remains owned by the Codex marker sampler. No public turn
outcome or event kind is removed. Unknown cannot authorize send, settle a
mailbox notice, manufacture completion, or clear pending approval attention.

## Claude permission answers (#3687)

The managed `agent-hook dispatch --product claude` provider-output path keeps
its synchronous `PermissionRequest` process alive for an explicit answer. The
existing activity policy records the request first. A policy block is never
overridden; shadow and diagnostic JSON dispatch do not wait or answer. Raw
`activity hook` telemetry alone cannot answer a permission request.

The reviewed external range is **Claude Code 2.1.317 through 2.1.317**. The
permission gate reuses the native notice version parser but owns its narrower
bounds: the notice module's audited range does not authorize permission
answers. Missing/unreadable versions return
`permission-provider-version-unavailable`; versions outside the reviewed range
return `permission-provider-version-unsupported` from the hook relay. Raising the range requires a
reviewed permission-contract audit. Fixtures exercise these boundaries; no live
approval probe is claimed by this implementation.

Terminal admission applies this fence per session, using that session's selected
Claude binary (`agent_bin`, or the configured Claude binary when unspecified).
The version is read on each attempt; a fleet with mixed provider versions can
therefore use different answer paths. For **2.1.317**, any pending permission
attention refuses terminal input with `claude-permission-hook-required`.
For a positively identified version **below or above 2.1.317**, explicit `send`
or authenticated `/send` on an ordinary permission dialog may deliver a single
`enter`, `escape`, `up` or `down`, or a bare newline alone. Text, including
`--allow-blocked`, and batches are refused with `permission-terminal-input-unsupported`.

Immediately before the write, under the record lock and provider-ingress fence,
a fresh pane capture must show the live dialog with no composer below it.
An ordinary dialog requires a permission question. Both numbered and unnumbered
Claude Code 2.1.354 dialogs share a strict footer check: the rows after the
choices, joined with spaces when wrapped across narrow rows, must form a
closed, ordered list of ` · `-separated hints ending with `esc to cancel`,
preceded optionally by `tab to amend` and/or
`ctrl+x r to report unwanted prompt` in that order (numbered dialogs also
accept legacy single-row `Esc to cancel...` footers).

Numbered dialogs require Yes/No choices, a selected numbered choice and that
footer. For Claude Code 2.1.354's unnumbered tool dialog, the only rows after
the question are `No`, then `Yes` (exactly one prefixed with `❯` and a space),
then that footer. Blank lines are ignored. Only one optional title row may
follow the footer. It must start with at least three `─` characters and end
with exactly one `─`, with a single space on each side of the title, as in
`─── Session title ─`. The title must be nonempty and contain no `─` or control
characters.

For `ExitPlanMode` with current approval attention outside the reviewed range,
`send` and authenticated `/send` admit **one Escape only**. The Claude Code
2.1.354 plan controls must end the pane with the question, all three numbered
choices, one selection, the feedback hint and the edit/cancel footer.
The first choice can offer auto mode or a switch to bypass permissions.
At 80 columns the bypass option wraps its last word onto a second row.
Enter, bare newlines, navigation, text and batches remain refused.

On this screen `permission list` and the HTTP inventory return
`permission-provider-version-unsupported` with instructions to dismiss using
`agent-session send <id> --key escape` or review and approve interactively using
`agent-session attach <id>`. Listing grants no authorization for a later send.

`AskUserQuestion` uses clarification tracking. Answer it in the attached terminal.
Neither interactive tool accepts a permission hook decision.

Missing, failed or unrecognized screen evidence refuses with
`permission-dialog-unobservable`. Existing runtime/provider identity guards
still apply. This external-provider path cannot correlate the answer to a tool
call; a screen observation is not an atomic provider acknowledgement.
An admitted attempt records the content-free typed reason
`permission-provider-version-unsupported`, runtime id, key and timestamp in
private `permission-terminal-admission.json`; this is admission evidence, not
proof of delivery or execution. It contains no pane text or tool arguments.

An unreadable, failing or timed-out version refuses with
`permission-provider-version-unavailable`, `retryable: true`, and a message
that the attached terminal remains available. No version failure is cached:
retry re-reads the binary and can admit a newly readable out-of-fence version.

The hook requires exactly one open `PreToolUse` call matching the recorded
approval in the current runtime, provider session and turn. Missing or
ambiguous calls remain conservative. A private per-call lease prevents duplicate
waiters. Each live hook publishes a fresh UUID plus the projected call id through:

```sh
agent-session permission list <id> --format json
agent-session permission answer <id> --request-id <uuid> \
  --call-id <projected-call-id> --decision allow --format json
# Use --decision deny to refuse exactly this call.
```

The operator-authenticated daemon exposes the same inventory at
`GET /sessions/{id}/permissions` and answers at
`POST /sessions/{id}/permissions` with the strict JSON body
`{ "request_id": "<uuid>", "call_id": "<projected-call-id>", "decision": "allow" }`
(or `deny`). Authority is the local OS owner for CLI operations, or the existing
daemon operator bearer token for HTTP. Mailbox and coordination credentials
cannot authorize the HTTP operation. There is no automatic approval policy.
The inventory and receipt contain no raw provider ids, input or socket path.

An answer is checked again by the live hook under record/activity locks and an
exclusive provider-ingress fence,
immediately before it emits `hookSpecificOutput.decision.behavior`. It cannot
update tool input, save permission rules or widen permission modes.
A successful receipt reports `outcome: delivered_to_hook`, never tool execution
or a provider acknowledgement.
Missing acknowledgement is `permission-delivery-unknown`; do not replay it to a
new request. Attention is settled only by the existing correlated result or turn
lifecycle, including after an explicitly delivered denial.

Wrong call ids return `permission-call-mismatch`; absent, expired or consumed
request UUIDs return `permission-request-gone`. Stale runtime/turn/attention,
uncorrelated calls and a disconnected hook send no answer. The waiter repeats
identity checks while waiting and on delivery. A later request has a new UUID,
so an old answer cannot land on it or in the composer. Pending provider ingress
returns `permission-event-pending` before hook-answer delivery. Terminal writes
retain the existing `send-provider-event-pending` refusal for queued ingress.
Terminal admission checks all
pending attention entries, including approvals behind other attention and unknown
overflow, and retains the ingress fence only during immediate pane writes, never
while waiting for a provider acknowledgement.

A structured Claude prompt admits once before its paste and keeps that fence
through its Enter, so a hook writer arriving after the paste waits instead of
refusing the Enter; pending ingress before the paste refuses with nothing pasted.

Setup writes a **600-second** timeout for Claude `PermissionRequest`; the
internal wait expires at **540 seconds**, and its dispatcher bound is **550
seconds**. Expiry returns no permission decision. Setup reports a stale timeout
as drift and refreshes its owned handler; activity readiness reports a missing
or stale owned `PermissionRequest` registration. Refresh hook setup before or
with the upgrade on each host. Install `agent-hook` and `agent-session` from the
same release and restart the provider so its hook configuration is current.
On the audited provider version, absent/incomplete hooks leave remote answers
unavailable and attention stays open. Only known out-of-fence versions use the
guarded key path above; `--allow-blocked` never opts into it.

Ordinary composer/send guards remain required. Direct interactive terminal
attach remains the human takeover path; it is not the structured permission
answer API. Codex is unchanged. After release, the tester uses a disposable
session on a reviewed provider version: trigger one permission, list its request,
refuse a wrong call id, allow the matching request, then trigger another request
and deny it. Verify the old UUID is refused and a missing hook stays unanswerable.
