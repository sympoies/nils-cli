# Provider turn signal evidence

## Status and scope

This report freezes the provider lifecycle evidence used by
`agent-session.turn-event.v1` and `agent-session.turn-state.v1`. It was audited
on 2026-07-11 against Codex CLI 0.144.1, Claude Code 2.1.206, and the
agent-session 1.21.17 implementation baseline. The Hermes provider audited at
that time has since been retired from agent-session; its hooks, fixtures, and
setup rows no longer exist. The exact
attention addendum was audited on 2026-07-15 against Codex CLI 0.144.3 and
Claude Code 2.1.210. The Claude active-turn coverage addendum was audited on
2026-07-18 against the current hook reference and the live observations in
[issue #1278](https://github.com/sympoies/nils-cli/issues/1278). The Claude
prompt-identity addendum was audited on 2026-09-30 against Claude Code 2.1.285.
The support floors are deliberately the oldest versions directly covered by
this audit, not guesses about earlier releases.

The exact-attention contract was re-audited on 2026-10-22 against Codex CLI
0.162.1 using `app-server generate-json-schema` with an isolated home and no
credentials. Its request IDs, thread/turn binding and `serverRequest/resolved`
match the existing metadata bridge. `item/tool/requestUserInput` additionally
requires `isBlocking`; false requests are excluded from attention and malformed
flags are rejected.
Native MCP form names `form`, `openai/form`, and `openaiForm` share the bounded
clarification projection; URL requests remain authentication attention.

The version is explicitly admitted; other newer versions remain `unverified`
in doctor until audited. Fixture replay covers projection,
parallel pending requests and exact resolution; no live authenticated request
or UI acceptance is claimed by this audit.

The fixtures under `tests/fixtures/activity/` contain lifecycle identifiers and
event names. Prompt text, assistant output, tool input/output, commands, transcript paths,
credentials, and terminal content are removed before the normalized event is
created.

## Command execution items

The Codex CLI 0.180.0 app-server v2 schema and an isolated app-server run
against a local Responses fixture confirmed these ordered notifications.
Each pair shared `params.threadId`, `params.turnId` and `params.item.id`.
The two commands had distinct item IDs.

| Exit code | `item/started` | `item/completed` |
| --- | --- | --- |
| 0 | `commandExecution` with `inProgress` | `completed` |
| 1 | `commandExecution` with `inProgress` | `failed` |

The schema also defines `declined` as terminal. The managed proxy accepts
only command items on the bound thread and open turn. It drops command
content and output before queueing metadata. Other item types, hook-only
sessions and approval requests provide no Codex tool start evidence.

## Evidence sources

- [Codex hooks](https://learn.chatgpt.com/docs/hooks) documents concurrent
  matching hooks, additive discovery across active config layers, trust review,
  `turn_id`, and the `UserPromptSubmit`, `PermissionRequest`, `PostToolUse`, and
  `Stop` payloads.
- [Codex notifications](https://learn.chatgpt.com/docs/config-file/config-advanced#notifications)
  documents the `agent-turn-complete` notify surface and its `thread-id` and
  `turn-id`. Setup installs the exact agent-session argv when `notify` is absent
  or already owned. A bounded safe singular user argv is composed through the
  owned helper only when later removal can restore the complete config bytes;
  unsafe, oversized, nested-forward, or non-reversible values remain unchanged
  and block automatic setup. Codex appends its full notification JSON to that
  argv; agent-session discards content after parsing and never persists it, but
  the provider-supplied argv is transiently visible to same-host process inspection.
- [Codex app-server](https://learn.chatgpt.com/docs/app-server) documents
  structured turn failures and server requests. The audited 0.144.1/0.144.3
  schemas and live Unix
  WebSocket probe expose `Turn.status`, `Turn.error.codexErrorInfo`, the
  `error` notification, `account/rateLimits/read`, `turn/start`, `turn/steer`, typed
  `RequestId` (`string | int64`), five admitted blocking request methods, and
  `serverRequest/resolved`.
- [Claude Code hooks](https://code.claude.com/docs/en/hooks) documents parallel
  matching hooks, exact `AskUserQuestion` matching, shared `tool_use_id` on
  `PreToolUse`/`PostToolUse`/`PostToolUseFailure`, `PermissionRequest` without
  that id, general `PreToolUse` before each tool call, `SubagentStop` after a
  subagent finishes responding, notifications including `idle_prompt`, and
  `Elicitation` / `ElicitationResult` with an optional `elicitation_id` on both
  callbacks.

## Support matrix

| Provider | Audited floor | Classification | Start | Completion | Attention | Failure | Setup |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Codex | 0.144.1 baseline; exact-attention versions 0.144.1, 0.144.3 and 0.162.1; capacity enum re-audited at 0.153.4 | supported; exact attention and structured failure recovery require an audited agent-session app-server v2 runtime | `UserPromptSubmit`, observed | matching `agent-turn-complete`, authoritative; raw `Stop` remains journal evidence only | managed protocol authority: typed exact request/resolution; raw/unmanaged hook authority: `PermissionRequest` conservative latch | live app-server terminal `failed` + exact `usageLimitExceeded` or `serverOverloaded`, authoritative; raw TUI remains unavailable | additive hooks/notify plus capability-probed private Unix app-server runtime for fresh sessions |
| Claude Code | 2.1.206 baseline; Elicitation audit 2.1.210; prompt-identity audit 2.1.285 | partial; usage failure supported; Elicitation exact only when both callbacks carry the same non-empty id | `UserPromptSubmit`, observed; general `PreToolUse` provides observed progress/reactivation; `SubagentStop` is ignored | qualifying `Stop` plus fresh runtime/revision-bound structured idle; `idle_prompt` completes immediately | exact `AskUserQuestion`; conditional exact `Elicitation`; `PermissionRequest` bound to its tool call when unambiguous (exact), otherwise conservative latch; notification conservative latch | structured `StopFailure.error`, authoritative; only `rate_limit` can arm auto-resume | additive merge into `CLAUDE_CONFIG_DIR/settings.json` when the override is absolute; otherwise `~/.claude/settings.json` |

Versions below the audited floor remain usable. `activity doctor` reports them
as unverified and session views retain optional-field/activity fallback rather
than fabricating a phase.

## Finality and correlation findings

### Codex

Matching hooks from multiple sources run concurrently. A `Stop` observer cannot
know whether another matching hook will return a continuation decision, so raw
`Stop` cannot produce Waiting. The event is retained as `stop_observed` with
observed confidence. The official `agent-turn-complete` notification fires after
the completed agent turn and carries both thread and turn identifiers. The
adapter requires both, projects them through the same active-runtime namespace
as hook identifiers, and emits authoritative `turn_completed` only when the
runtime, provider session/thread, and open turn all match. A missing, malformed,
stale-runtime, wrong-thread, or wrong-turn notification cannot complete the
turn. Duplicate completion is idempotent.

`PermissionRequest` has `turn_id` but no request identifier shared with
`PostToolUse`; `PostToolUse.tool_use_id` cannot be correlated to the preceding
approval. Raw or unmanaged runtimes therefore use agent-session-owned opaque
attention ids and remain latched. Unrelated progress never clears them.

An audited managed app-server runtime instead preselects protocol attention
authority. The metadata-only proxy admits
`item/commandExecution/requestApproval`, `item/fileChange/requestApproval`,
`item/permissions/requestApproval`, `item/tool/requestUserInput`, and
`mcpServer/elicitation/request`, then clears only the same typed request id on
`serverRequest/resolved`. MCP elicitation `form` and `openai/form` map to
clarification, while `url` maps to authentication; an unknown or malformed mode
fails closed. JSON integer `1` and string `"1"` remain distinct in the bounded
in-memory pending table. Each occurrence receives a fresh opaque correlation
token, so sequential provider id reuse remains exact without retaining the raw
id in the activity snapshot, journal, replay index, or public state. The runtime
injects its authority into tmux; the installed generic `PermissionRequest`
command checks that environment before invoking the helper, which also protects
against an older helper during rollback. Protocol authority is selected only
when that exact guarded command is present and no second direct unguarded
reporter can bypass it; an unguarded or missing command keeps hook authority even
when app-server transport is available. Missing or
conflicting authority, wrong-turn or malformed recognized metadata, malformed
or lost proxy transport, a projection queue gap, or an unexpected permission
hook writes a durable generation-scoped unhealthy marker and degrades activity
to `unknown` until a new runtime generation. A dedicated health fence orders the
pending marker against activity commits and the durable auto-resume claim; the
stable mirror is then reconciled under the session-record lock. The marker
retains a monotonic public revision/timestamp and fails closed if unreadable or
if a parseable state is not itself a valid runtime-owned `unknown` state.
Authority never switches within a runtime.

The same runtime injection passes the daemon's current `PATH` to each new tmux
session. This is deliberately session-scoped: a tmux server may outlive the
serve daemon and retain its older global environment, but provider hooks in a
new pane must resolve the staged `agent-session` helper selected by the current
launcher.

For fresh agent-session-managed sessions, bounded version/help probes admit
only an explicit app-server transport allowlist plus Unix-listen support before
launching `codex app-server` and connecting the visible TUI through a private
metadata-projecting Unix WebSocket bridge. The bridge observes the exact TUI
connection and forwards its frames unchanged; bounded background projection
retains no message content, and any projection gap launch-fences and disables
an existing claim without closing the TUI. Direct TUI thread/turn creation is
serialized against manual-input cancellation before it reaches app-server.
The visible TUI creates the thread without a synthetic shell or model turn.
The daemon holds a second control connection for usage reads and continuation
submission. Both paths require the same bound thread, persist only a private
SHA-256 binding, and fail closed on mismatch. A
matching non-retrying `error` notification followed by `turn/completed`, or a
terminal failed Turn carrying the same structured error, maps
`usageLimitExceeded` to `usage_exhausted` and `serverOverloaded` to the internal
`provider_capacity` cause. The latter arms auto-resume only when that managed
session is already opted in; it uses the private control connection and never
terminal input. Wrong threads, wrong turns,
non-terminal statuses, retrying errors, reordered partial envelopes, unknown
values, malformed usage snapshots, and monitor gaps cannot arm or submit. Raw
thread/turn ids are runtime-scoped SHA-256 projections before persistence. For
same-turn mailbox steering, the exact control incarnation retains the raw
active turn id only in memory and sends it back to Codex after its projection
matches durable activity; human error text, prompts, output, and auth/account
payloads are discarded.

The persisted rollout history is not used to recover failures because the live
probe demonstrated that a failed quota turn can later appear as completed with
no error. Continuation therefore uses the same bound live connection and is
successful only after `turn/start` acknowledges a new turn id. Unknown outcomes
are terminal and never replayed. Capacity recovery submits the fixed message
`The selected model was at capacity, interrupting the previous turn. Please
continue from where you stopped.` after 30, 60, 120, 300, and 600 seconds
across at most five submitted attempts. A later successful completion or
manual input clears that chain.

### Claude Code

Matching hooks also run in parallel, and `Stop` hooks may continue the turn.
An inactive Stop with no background tasks supplies a completion candidate.
Fresh structured idle in the same runtime and accepted revision confirms it;
elapsed time does not. Missing fields, active Stop hooks, background tasks and
later accepted work prevent completion. The hook contract was audited through
Claude Code 2.1.289; the structured listing was audited at 2.1.317. StopFailure
remains immediately terminal and authoritative. Concurrent hooks mean raw Stop
alone is not proof that the turn ended.

`idle_prompt` is a later provider notification meaning that Claude is done and waiting
for another prompt, so it may yield observed Waiting.

Coordination notification delivery uses a narrower `Stop` trust rule without
changing the public turn-state reducer: the fixed mailbox prompt is eligible
only after a no-reactivation debounce, exact runtime recheck, and
`session_attached == 0`. It does not depend on the undocumented
`stop_hook_active` payload field.

General `PreToolUse` fires before every tool call, so the managed adapter installs
it as observed progress. It can re-establish Working after an observed
`idle_prompt`, closing the false-Waiting window before a long tool. `SubagentStop`
fires only after a subagent finishes and carries only the session's current
`prompt_id`, which does not identify the work the subagent ran under; it
is deliberately not admitted because a late background callback could resurrect
a genuinely waiting parent. Progress cannot clear
pending attention.

General Claude progress receives no stable provider event id and has idempotent
reducer semantics. It remains in the bounded journal and split-write repair path,
but uses the short semantic replay guard instead of the exact replay window
(at least the last 4096 entries) kept for lifecycle, failure, and attention
evidence.

`PreToolUse`, `PostToolUse`, and `PostToolUseFailure` expose the same
`tool_use_id` for `AskUserQuestion`. The adapter projects that raw id through a
runtime-scoped SHA-256 namespace before persistence, records clarification
attention at PreToolUse, and clears only the matching clarification after
success or failure. The installed-version live probe retained only event names,
tool name, id presence, and a one-way comparison digest; its Pre/Post digests
matched.

`Elicitation` and `ElicitationResult` are installed as an additional exact-or-
conservative pair. When both callbacks expose the same non-empty
`elicitation_id`, the adapter projects it into the same v1 exact-correlation
namespace; form mode maps to clarification and URL mode maps to authentication.
Because the provider contract makes the id optional, an identifier-less request
remains a conservative latch and an identifier-less result is ignored. Message,
URL, requested schema, response content, MCP server name, and raw id never enter
the normalized event.

The sanitized Claude Code 2.1.210 form canary observed both callbacks but no
`elicitation_id` on either side, so the installed form path is classified
conservative. A separate URL canary did not observe either callback and is
classified unverified-conservative. These installed results do not weaken the
conditional adapter: a future callback pair is admitted as exact only when the
same non-empty id is actually present; no version floor alone claims support.

`PermissionRequest` explicitly omits `tool_use_id`, even though later tool events
include one. A separate installed-version permission/progress probe reproduced
that asymmetry. Permission notifications also omit a stable request id. Those
signals remain uncorrelated conservative latches cleared only by a proven
completion, a new turn, or a runtime boundary; later progress may prove work is
continuing but never proves the request was answered.

`PermissionRequest` runs when a permission dialog is about to be shown, and a
`permission_prompt` notification likewise reports an actual prompt. Current
Claude emits both for one dialog, however, and the notification has neither a
request id nor a distinct resolution. The managed setup therefore owns
`PermissionRequest` and does not install the duplicate notification reporter;
user-owned or previously configured notification reporters still normalize
conservatively.

`AskUserQuestion` permission shadows are also ignored because exact
PreToolUse/PostToolUse correlation already owns that interaction. Other
permission requests remain authoritative over the payload's `permission_mode`
hint, including the `bypassPermissions` root/home deletion circuit breaker.

`prompt_id` names the session's current prompt, not the agent that emitted the
hook. A sanitized Claude Code 2.1.285 canary ran in manual permission mode and
retained only event names, tool name, notification type, agent type, id
presence, and one-way comparison digests. Across five runs it observed:

- A subagent's `PreToolUse`, `PermissionRequest`, and `SubagentStop` carry
  `agent_id` and the same `prompt_id` digest as the parent's events. After the
  user submitted a newer prompt while a background subagent was still running,
  that subagent's later hooks carried the newer prompt's digest. A subagent
  request therefore binds to the turn that is open and cannot supersede it, so
  the adapter keeps one turn projection for parent and subagent hooks.
- The parent's raw `Stop` fires while a background subagent is still working,
  and `idle_prompt` for that prompt can follow while it still is. The
  subagent's later hooks then arrive under the prompt that was just completed,
  so that prompt stays in use after its turn closed. The `PreToolUse` that
  precedes a `PermissionRequest` reopens the turn as progress; a request that
  is the first admitted event under the completed prompt meets no open turn,
  and it is live rather than late.
- A background subagent or a background shell task finishing wakes the parent
  with `UserPromptSubmit` under a new `prompt_id`, and that wake's `Stop` and
  `idle_prompt` carry the new value. A wake is therefore announced; the
  unannounced turn that an attention request supersedes is one whose
  `UserPromptSubmit` event was never recorded.

`StopFailure` exposes a documented finite `error` enum. The adapter treats that
enum as authoritative failure classification and maps it to the metadata-only
`failure_reason` allowlist. On `authentication_failed`, a recognized revocation
message maps to `authentication_revoked`. The adapter discards the raw
`error_details` and `last_assistant_message`. A `StopFailure` carrying `agent_id` fired inside a
subagent and is ignored; the main thread never carries that field. Only `error == "rate_limit"` maps to
`usage_exhausted`; authentication, organization, billing, invalid request,
server, max-output-token, and unknown controls remain non-resumable. The
sanitized `auto-resume-failures.jsonl` fixture freezes this matrix.

## Concurrency, continuation, and privacy probes

The executable fixtures cover:

- two concurrent attention requests, correlated one-by-one clearing, and a
  metadata-only `pending_count`;
- exact AskUserQuestion request/success/failure correlation and independent
  clearing alongside unrelated generic attention;
- conditional exact Claude Elicitation form/URL correlation, identifier-less
  conservative fallback, setup parity, and content-field rejection;
- all five admitted Codex server-request methods, typed integer/string id
  separation, per-occurrence tokens with sequential id reuse, MCP mode mapping,
  concurrent `2 -> 1 -> 0` clearing before completion, idempotent unmatched or
  repeated resolution, queue/shape bounds, wrong-turn rejection, authority
  suppression, source-guard capability selection, transport-loss and malformed-
  frame degradation, stable marker revision across unrelated record updates,
  invalid/nondegraded-marker rejection, held-session-lock authority breach,
  guarded-plus-unguarded source rejection, and no same-runtime recovery;
- unrelated progress while attention is pending, including monotonic
  `current_turn.last_progress_at` without phase relaxation;
- Stop followed by continuation/new-turn evidence;
- raw Codex Stop followed by matching authoritative completion, plus wrong
  thread/turn, missing identifier, duplicate, stale-runtime, malformed, and
  oversized notification cases;
- duplicate and out-of-order normalized events;
- rejection of a delayed prior-runtime event before host timestamping;
- runtime/provider-session binding and runtime-scoped projection of raw
  provider identifiers;
- raw provider payloads containing content fields, proving those fields do not
  enter the snapshot or journal;
- bounded attention overflow, a fixed-size replay index independent from the
  journal horizon, recoverable split writes before events or runtime changes,
  runtime-generation/header binding, missing/swapped replay fail-safe behavior,
  repeated-hook semantic idempotency, additive-field preservation, private
  quarantine, deterministic current-runtime diagnostics, and mode-0600
  snapshot, replay, journal, diagnostic, and lock files;
- dry-run, additive apply, repeated apply, repair, and owned-entry-only removal
  for all three provider configs, including Codex notify absence/ownership,
  reversible user-owned argv composition, literal no-shell forwarding, bounded
  downstream hangs/failures, and unsafe/recursive conflict preservation.
- `--repair --dry-run` emits a content-free Codex notification preview. Safe
  foreign argv that cannot satisfy byte-exact removal is identified only by
  argument count and SHA-256 of compact JSON plus one LF; apply remains blocked
  and both config files remain byte-identical. The preview also emits a plan
  digest over the exact current and proposed bytes of both Codex files; repair
  requires the same digest and rejects missing or stale review evidence before
  either write.

The live release probe uses a no-content marker turn for each installed provider
after the released binary is installed. Retained evidence records only provider
version, event names, phase/revision changes, and pass/fail status.

Provider hook and notification normalization is isolated in
`src/activity/provider.rs`; reducer, persistence, replay, and public projection
remain in the central activity owner. Characterization tests continue consuming
the existing provider fixtures across that boundary.

The privacy-scrubbed
`tests/fixtures/activity/provider-activity-scenarios.json` corpus names the
interruption, dropped completion, conservative permission, exact prompt, nested
completion, background helper, transcript, OSC, reconnect, ordering, and
provider-drift cases executed against the producer reducer. The consumer owns a
separate canonical wire fixture and poll/SSE parity tests for the same public
contract. Both fixtures record only allowlisted metadata and expected
categories; neither contains captured pane, prompt, command, response,
transcript, or provider identifier.

The activity sampler reads structured Claude state and terminal shadow
diagnostics for Codex. It publishes bounded rule/version/projection metadata.
Fresh same-runtime/revision Claude idle plus a qualifying Stop projects
completion; unavailable Claude state projects unknown with a fixed reason.
Other idle evidence can only establish sustained interrupt uncertainty and
cannot resolve approval attention or invent a terminal outcome. Pane data is
never used for Claude activity classification.

## Setup selection and failure behavior

No audited provider offers an invocation-scoped hook flag that covers all
interactive sessions started by agent-session. The selected mechanism is the
third preference: explicit `activity setup --dry-run`, followed by an additive,
idempotent merge into the provider's user config. Existing hook arrays and
unrelated config keys are preserved; removal deletes only the exact
agent-session-owned command entries. Setup refuses an observed concurrent
source-file change instead of replacing the newer configuration.

Codex setup plans both user-layer hook sources before selecting one lifecycle
representation. If `config.toml` already contains actual `[[hooks.<Event>]]`
groups, setup owns a separate marker-bounded inline block outside other owners'
marker blocks, migrates exact agent-session handlers out of `hooks.json`, and
deletes that JSON file only when no user-owned content remains. A
`[hooks.state]` table alone does not select inline hooks. JSON-only installs
remain additive in `~/.codex/hooks.json`. If inline hooks are active and
`hooks.json` also contains non-agent-session lifecycle handlers, dry-run,
apply, and repair fail closed without mutation, and doctor reports the
representation conflict for a manual ownership decision. `--remove` remains
permitted to clean exact agent-session handlers from both sources without moving
user content. Extra fields on an otherwise matching command handler make the
complete handler user-owned: dry-run/apply/repair fail closed, and remove
preserves it even when it appears between the agent-session TOML marker lines.
Completion continues to use the provider's singular
top-level TOML `notify` argv in `~/.codex/config.toml`. Setup inserts a
selector-backed `agent-session activity notify --agent codex` argv, recognizes
the owned form idempotently, and removes it on request. A safe user-owned
string argv is encoded into the owned command only after a simulated removal
reproduces the full original TOML bytes. The helper executes that argv directly
without a shell, appends the provider payload literally, suppresses child I/O,
and kills the child process group after two seconds. A depth marker and nested
forward-flag rejection prevent recursive fan-out. Notification ingestion uses a
non-blocking activity lock so contention cannot postpone the preserved notifier;
on contention, a detached `activity event` retry receives only the normalized
metadata through stdin and waits up to five seconds for that lock. It clears the
diagnostic after durable success or records a sanitized timeout/ingest code on
terminal failure, preventing unbounded blocked workers while preserving the
authoritative completion across transient contention. Removal decodes and
restores the original argv. Unsafe, oversized, non-string, nested-forward, or
non-reversible
values return a content-free conflict before mutating the hooks file.
For repair review, `activity setup --agent codex --repair --dry-run` keeps both
files untouched and reports current/candidate mode, exact-reversal status,
argument count, and a compact-JSON-plus-LF SHA-256 without exposing argv. A
non-reversible serialization remains blocked; the preview does not authorize or
perform normalization. The preview's separate plan digest binds the exact
current and candidate bytes for both files. Applying repair requires it via
`--expected-preview-digest`; any missing, malformed, or stale digest fails
before mutation. Setup and doctor report the selected representation, pending
migration, conflict state, and active hook path. Inline migration changes Codex
hook source identities, so operators review the new definitions through
`/hooks` and verify the absence of the dual-representation warning in a fresh
session.
Claude does not have this two-file reviewed-plan contract, so the same
combined flags reject with `provider-repair-preview-unsupported`; ordinary
dry-run and repair remain separate supported actions for that provider.
Apply/repair/remove parse and plan both physical files before either mutation;
the reviewed digest binds file creation, replacement, and deletion candidates.
A guarded second-write failure restores the first write, including an already
deleted owned-only JSON source, while a rollback race surfaces an explicit error
naming both metadata-only paths. Remove discovers JSON versus inline ownership,
removes only exact agent-session handlers plus notify, and never recreates
`hooks.json` after inline convergence.

Claude setup adds a general `PreToolUse` progress hook plus exact
`AskUserQuestion` matcher groups for `PreToolUse`, `PostToolUse`, and
`PostToolUseFailure`, while retaining the general `PostToolUse` progress hook.
Previously managed `SubagentStop` progress handlers are retired during setup or
repair without touching user-owned handlers. Claude Code deduplicates identical
matching command handlers. The exact `AskUserQuestion` normalizer arm runs before
general progress, and an AskUserQuestion completion is ingested once even though
the exact and general PostToolUse groups both match.

Provider hooks and the Codex completion notification invoke the local binary
without network access. They no-op when
`AGENT_SESSION_ID` or `AGENT_SESSION_RUNTIME_ID` is absent, accept at most 64 KiB
of JSON, project only allowlisted metadata into a normalized event, and always
exit successfully to the provider. Telemetry failure can make state unknown or
stale, but cannot block a prompt, tool call, approval, or completion.

The connection-scoped `provider-prompt.v1` title channel remains independent.
Its prompt text, attach events, reconnect behavior, queue drops, and event ids
are never lifecycle input and never enter activity persistence.

## Provider interrupt uncertainty addendum

The [official hooks reference](https://code.claude.com/docs/en/hooks#stop),
checked on 2026-10-07 through Claude Code 2.1.289, excludes user interrupts
from Stop. Cancelling a tool also does not emit PostToolUseFailure. The chosen
Claude contract uses the first fresh runtime/revision-fenced structured idle
observation for `unknown` / `claude_turn_outcome_unknown` when an open turn has
no qualifying completion. Generic idle does not distinguish an interrupt,
manual denial or lost completion. The #3686 [audit](specs/session-runtime-v1.md#claude-interrupt-and-denial-audit-3686)
removes Claude’s sustained-idle timer: there is no suspected-interrupt inference.
Pending attention remains intact, and no pane marker or composer requirement
participates. New hooks, non-idle readings and runtime/revision changes invalidate
the observation. A later qualifying Stop plus fresh matching post-Stop idle still
establishes completion without a timer.

Codex's `Conversation interrupted` marker uses the same sustained window and
runtime/revision/current-turn/attention fences. Action-required titles and active
working indicators take precedence. Codex's visible `esc to interrupt` affordance
remains working evidence when the renderer changes the work header; a stale
interruption marker cannot override it. Composer text remains uncertainty because
plain captures cannot distinguish renderer placeholders from drafts; it never
confirms completion or waiting. Claude safe-input composer checks remain separate from activity classification.

## Claude permission resolution addendum

The [official hooks reference](https://code.claude.com/docs/en/hooks#permissionrequest),
checked on 2026-10-07 through Claude Code 2.1.289, exposes no approval-resolved
hook and no tool_use_id on PermissionRequest. Tool progress cannot safely clear
an uncorrelated latch: parallel calls can share both tool name and input. Known
approvals clear at same-turn Stop; mismatched or missing prompt identity,
clarification and ambiguous overflow remain conservative. StopFailure is terminal.
PermissionDenied reports only auto-mode denial; a manual dialog denial has no
resolution hook. Observing denial cannot resolve an unrelated open approval.
Managed policy must register observational PermissionDenied alongside its
supporting decoder before deployment.

The 2026-11-12 addendum below supersedes
the earlier statement that no tool-name or input fingerprint is retained: an
approval that matches exactly one open call is now cleared by that call's own
result.

## Claude approval correlation addendum

Audited on 2026-11-12 against Claude Code 2.1.317 for
[issue #3591](https://github.com/sympoies/nils-cli/issues/3591). Labels follow
the [session runtime](specs/session-runtime-v1.md#evidence-basis) document:
**[F]** measured, **[I]** inference, **[N]** not measured.

Method **[F]**: one interactive Claude session in an isolated tmux server, hook
recorders on `UserPromptSubmit`, `PreToolUse`, `PermissionRequest`,
`PostToolUse`, `PostToolUseFailure`, `PermissionDenied`, `Stop` and
`Notification`, default permission mode, a file-creating Bash command that
needs approval. One approved run (n=1, a failing command so the failure hook
fired) and one manually denied run (n=1). Payload values below are shapes only;
no prompt, command or path text is retained.

- **[F]** `PermissionRequest` carries `session_id`, `prompt_id`, `tool_name`, a
  `tool_input` identical to the preceding `PreToolUse` for the same call, and
  `permission_suggestions`. It carries no `tool_use_id`.
- **[F]** `PreToolUse` preceded `PermissionRequest` for the same call
  (about 2 s earlier in both runs, hook delivery time). `PreToolUse` and the
  result hooks carry `tool_use_id`.
- **[F]** After approval, `PostToolUseFailure` for the same `tool_use_id`
  followed the failing command and repeated `tool_input`. `PostToolUse` with the
  same shape was seen only for an auto-allowed call, not after a dialog **[N]**.
- **[F]** After a manual denial from the dialog no hook fired: no
  `PermissionDenied`, `PostToolUseFailure`, `PostToolUse` or `Stop`. The TUI
  showed the turn as interrupted. This agrees with the spike observation on
  #3585 that `Stop` does not fire on interrupt.
- **[I]** Because `PreToolUse` hooks complete before Claude decides on a
  permission prompt, the start of a call is recorded before its request when
  hook delivery succeeds. A lost `PreToolUse` leaves the request uncorrelated,
  never wrongly correlated.
- **[N]** Parallel calls with different inputs and with identical inputs were
  not run live; the rules for them (bind on a unique digest match, otherwise
  keep the conservative latch) are covered by synthetic payload tests only. MCP
  tools, subagent calls, `bypassPermissions` and auto mode were not exercised.

The `tool_call` rules, the bounded `tool_name` and the limits are normative in
the [turn-state contract](turn-state-contract.md#approval-and-tool-call-correlation).
No Stop payload field proves that no other Stop hook will continue the turn.
The timer has now been removed: completion requires fresh structured idle
bound to the candidate runtime and accepted revision. Missing or unavailable
structured state keeps Stop pending; it cannot complete through elapsed time.

## Claude activity rule removal (#3592)

The approved [inventory](specs/session-runtime-v1.md#claude-rule-inventory-for-3592)
maps every removed activity screen rule to its structured field or hook
event, and names the retained rules with no equivalent. The listing integration
requires Claude Code 2.1.317 or newer, audited at 2.1.317; this is a supported
integration floor, not evidence of the provider's first listing release.
Unavailable sources project unknown with fixed reasons in the activity
diagnostic and observation, without terminal fallback. Per-cause fixtures cover
missing/old binary, timeout, malformed output, missing/unmatched identity,
unknown state and conflicting entries.

Safe composer/dialog checks still guard terminal input: structured state does
not expose drafts, cursor location, exact pasted bytes or whether Enter would
answer a dialog. Manual denial still has no result hook to correlate; exact
and conservative approval latches retain their existing boundaries. Terminal
authentication recognition remains for incidents without a structured failure.

Validation here uses sanitized structured fixtures only. It claims no new live
denial/interrupt measurement and no measurement of app-server serialization
between TUI and control-channel turns (F4).

## Codex approval answers (#5291)

**None of the nine combinations passed all five gates.** In the
[approval design](specs/codex-approval-answers-design.md#pre-implementation-probe-gates),
P2 requires the server to refuse a response from another connection. The
control client could decide a pending request. P5 also needs a way to identify a
late reply after request id reuse. The observed replies lack that information.

### Live results

On 2026-12-27 the probe ran the exact versions in
[`exact_attention.rs`](../src/codex_app_server/exact_attention.rs). Each method
below expands to `item/<method>/requestApproval`. P3 gives one allow and one
deny sample in milliseconds, in that order. Pass means the stated observation
held in the trial. Fail means the design's required condition did not hold or
could not be established.

| Codex CLI | Method | P2 routing | P1 duplicate | P3 allow / deny (ms) | P4 interrupt | P5 safe reuse |
| --- | --- | --- | --- | --- | --- | --- |
| 0.144.1 | commandExecution | Fail | Pass | Pass 0.42 / 0.89 | Pass | Fail |
| 0.144.1 | fileChange | Fail | Pass | Pass 0.82 / 0.44 | Pass | Fail |
| 0.144.1 | permissions | Fail | Pass | Pass 0.52 / 0.57 | Pass | Fail |
| 0.144.3 | commandExecution | Fail | Pass | Pass 0.55 / 0.58 | Pass | Fail |
| 0.144.3 | fileChange | Fail | Pass | Pass 1.49 / 0.52 | Pass | Fail |
| 0.144.3 | permissions | Fail | Pass | Pass 0.84 / 0.71 | Pass | Fail |
| 0.162.1 | commandExecution | Fail | Pass | Pass 0.48 / 0.57 | Pass | Fail |
| 0.162.1 | fileChange | Fail | Pass | Pass 2.02 / 0.57 | Pass | Fail |
| 0.162.1 | permissions | Fail | Pass | Pass 1.09 / 0.50 | Pass | Fail |

### How to repeat

Use the matching Linux x64 CLI for both processes and check `codex --version`.
For each case create a private temporary directory with fresh home, Codex home,
working directory and scratch space. Use a read-only sandbox, on-request
approval, user review and `features.request_permissions_tool=true`. Keep the
targets outside the working directory within the same temporary directory.

1. Point a local model provider at a loopback Responses fixture. Stream one
   tool call on the first request of a turn and finish after the tool output.
   Use an escalated `exec_command` to touch an empty marker, an `apply_patch`
   heredoc through `exec_command` to add a small file, or `request_permissions`
   for write access to one disposable target. Check the actual request method.
   The fixture controls tool selection only. The real CLI handles approvals.
2. Start a private `codex app-server --listen unix://<socket>`. Initialize a
   second client with `initialize` (experimental API) and `initialized` on that
   socket. Connect the matching `codex --remote` TUI in a pseudo-terminal
   through a temporary Unix WebSocket relay to the same server.
   Start the turn from the TUI. Observe both streams and the visible dialog.
   Hold TUI replies in memory when controlling order.
3. Match the typed request id on `serverRequest/resolved` and the originating
   turn on completion. Check the marker for commands and edits, or the returned
   grant for permissions. Record only outcomes and timings. Stop both children,
   close the relay and fixture, and remove the temporary tree after each case.

### Observations

- **P2.** Only the TUI received the approval request. While its dialog was open,
  the initialized control client sent a response using the id observed by the
  relay and the method-specific result. It needed no thread subscription,
  thread id or turn id. The dialog closed without a TUI reply. The TUI stream
  showed one matching resolution and the requested outcome. Across three fresh
  trials per cell, all declines settled (27/27). Command accepts also settled
  and created the marker (9/9, three per version). For edits and
  permissions the control test covered denial only.
- **P1.** Forward a TUI allow, wait for its resolution, then send the opposite
  response on the TUI connection. Each trial produced one resolution for
  the original id. The allow took effect. A subsequent `thread/loaded/list`
  succeeded and the same TUI answered a second approval. This covers a settled
  duplicate with a distinct next id.
- **P3.** Measure monotonic time from immediately before writing the decision
  on the TUI path to receipt of the matching resolution. Both outcomes settled
  once and the dialog disappeared. Permissions used the requested grant or an
  empty grant with turn scope. The samples measure local settlement only.
  They give no upper bound on latency or guarantee of tool completion.
- **P4.** Send `turn/interrupt` while the dialog is open. Each turn ended with
  a matching resolution, no upstream approval answer and no visible dialog.
  The TUI stayed connected. Writer close was not run because the gate permits
  either termination path.

### P5 races and reuse

**Measured.** In a disposable relay, hold a TUI allow against an injected
deny, then reverse the decisions. Try each winner first and withhold the loser
past resolution. One response went upstream and its decision took effect.
Interrupting before delivery sent zero answers. With no local keypress the
open dialog disappeared on remote resolution and on interruption. With a
keypress the TUI could dismiss it before the server settled.

After remote denial or interruption of A, start a second turn B. The server
assigned different integer ids to A and B. To force reuse, present A's id
again to the real TUI for B and map B's resolution back to that id. Hold A's
TUI allow and choose cancellation or an empty grant for B. Release A to the
relay before B's reply, after it in another trial, then repeat without an A
frame. The harness knew which frame it had held and discarded it. B stayed
open until answered, resolved once from its own reply and dismissed on the
connected TUI. This tests forced reuse on the TUI side only.

**Why P5 fails.** Both TUI replies contained only `id` and `result`. The
relay's knowledge of the delayed frame was external to those replies. An
id-only relay cannot tell a late allow for A from a legitimate allow for B.
Dropping the next reply also loses B when A sends nothing. The generated
`RequestId` schemas specify the id types but give no lifetime guarantee.
Natural reuse and a provider guarantee excluding delayed frames remain
unverified.

**Design implications.** Require a single authority over every connection
capable of answering, including control clients, or require the server to
bind replies to the requesting connection. Require a distinct occurrence id
on the TUI response path or a documented no-reuse interval covering delayed
frames. Until both conditions hold, the verified answer subset is empty.
