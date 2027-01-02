# Session Lifecycle Operations

This runbook owns the CLI semantics for driving one managed session after it
starts: sending input, clearing and rebinding its conversation, resuming,
deleting, reading logs, switching accounts, and the model and secret-safety
rules that apply throughout. The HTTP routes that share these code paths are
specified in [Serve API v1](../specs/serve-api-v1.md); turn phases and provider
hooks are specified in the [turn-state contract](../turn-state-contract.md).

## Default session mode

To choose how a new Claude session runs on a host, put `session-modes.json` in
the directory selected by `--state-dir` or `AGENT_SESSION_STATE_DIR`:

```json
{"claude_default": "terminal"}
```

It is read on each create, so it takes effect without restarting the daemon.
Existing sessions keep their mode. The values, the refusals and the creates that
ignore the setting are in [session modes](../specs/serve-session-modes-v1.md).

## Requiring a Claude account

To require a bound account for managed Claude launches, set this boolean in
`admission.json` under the destination's `--state-dir` or
`AGENT_SESSION_STATE_DIR`. It can share the file with `max_active_sessions`.

```json
{"require_claude_account": true}
```

The destination reads the file on each admission. A missing file, omitted key
or `false` leaves account selection unchanged. A non-boolean value, including
`null`, gives `session-admission-config-invalid`.

An unbound launch returns `claude-account-required` (exit 65, HTTP 422) before
creating a session or starting tmux or the provider. For a fresh start, use
`agent-session start --agent claude --via-console --account ACCOUNT` or select
an account in the [create request](../specs/serve-session-create-v1.md).
A broker-selected `current_default` also counts. Fresh direct starts and
one-shot runs have no account selector. A launch profile, a custom endpoint
or a configuration directory alone cannot supply a binding.

Conversation resume can reuse a verified original account. Stopped sessions
keep their saved account and queued switch rules. Without a binding, restart
refuses before stopping the runtime, and history import cannot substitute a
broker default. A named archived account counts as bound once the destination
broker verifies it. An unavailable name returns HTTP 503
`history-resume-account-unavailable` without falling back to another account.
An unknown account or a recorded host login returns HTTP 422
`claude-account-required` before profile readiness when the policy is enabled.
Resuming an already-running session remains a no-op.
Other providers and the standalone `claude` command are unaffected.

## Active-session admission

To limit concurrent sessions sharing a local state root, put `admission.json`
in the directory selected by `--state-dir` or `AGENT_SESSION_STATE_DIR`:

```json
{"max_active_sessions": 1}
```

The optional value is a non-negative integer: `0` refuses all new admissions;
missing file, omitted key, or `null` keeps the default unlimited behavior.
The setting is read on each admission, so CLI and daemon callers using the same
state root share the effective policy without restarting the daemon. Capacity
admission is independent of advisory work-context claims and applies across
coordination modes. Keep the
state root operator-owned and replace the settings file atomically when editing
it. Lowering the limit never evicts an existing session.

Admission serializes the capacity check and slot reservation before tmux or
provider launch. It covers interactive `start`, one-shot `run`, HTTP/Console
creates, history imports creating a new session, and stopped-record reactivation
through resume/restart. Resuming an already-running session uses its existing
slot. Existing owner, incarnation, lifecycle, and idempotency fences still apply.

A new session reserves its slot as soon as its directory exists under the
per-session lifecycle lock. Other creators can count that slot while the first
record is being written. Running sessions continue to occupy capacity across
CLI exits and daemon restarts. Stopped/deleted sessions and failed or cancelled
creates without a live runtime release capacity. An uncertain runtime remains
counted until it is verified stopped; admission never kills another session.

For a handover, use `agent-session start --replaces ID` with the full ID of
the session to retire. Check that the new session works, move traffic, then
close the old session yourself. If startup fails, the old session stays in
place. The flag changes only admission. It grants no extra load, memory or
quota allowance.

At exactly the positive limit, one create may exceed it by one if that ID
occupies a slot in the destination state root. The same occupancy rules apply
to both participants, including uncertain liveness. Below the limit the create
uses ordinary capacity. A prefix, an unknown ID, a stopped session or an ID
only present elsewhere gives no extra capacity.

Both slots count. While both participants occupy slots, an unrelated exit or
a daemon restart cannot grant another exception. Ordinary starts still need
occupancy below the limit. Under `session-admission.lock`, the creator records
the pair in the private `coordination/session-replacement.json` before releasing
the lock. Once either slot is released, a later grant can overwrite the stale
pair. A creator that dies before writing its first record releases its lifecycle
lock, so its empty directory no longer counts. No timer is required.

While the host is over the limit, an in-place restart returns
`session-capacity-exceeded` before asking the provider to exit. A queued
Claude account switch stays queued, and authentication failover leaves the
running session in place. Retry the restart once occupancy returns to the
limit. A stopped session still needs a free slot to resume.

Read the effective policy and current occupancy with:

```sh
agent-session diagnose --format json
```

The additive `data.admission` object contains only `max_active_sessions`
(integer or `null`), `active_sessions` (non-negative integer) and
`unknown_sessions` (the number already inside `active_sessions` that is counted
only because liveness could not be determined). Text diagnostics show the same
values. This read-only snapshot does not create a state root, normalize registry
state, change session records, or launch a provider; it may probe tmux liveness.
Occupancy can change immediately after the snapshot.

On a capacity refusal, CLI commands exit `1` with `error.code` set to
`session-capacity-exceeded`. The refusal's `error.details` contains
`max_active_sessions`, `active_sessions`, `unknown_sessions` (the number
counted because liveness could not be determined), `retryable: true`,
`next_action: "wait-for-capacity"`, and bounded `recovery` metadata with
`safe_to_retry: true`; the human message tells the operator
to stop or delete an active session. No refused create leaves a session directory
or starts tmux/provider work. HTTP callers receive the same code and details with
HTTP `409`; see [session creation v1](../specs/serve-session-create-v1.md).
An unreadable or invalid settings document refuses admission with
`session-admission-config-invalid` instead of silently disabling the limit.

Occupancy read or validation failures refuse admission with the path-free
`session-admission-state-unavailable` error. They never treat unavailable state
as empty capacity or expose a local record path.

## Start origin and workspace

`agent-session start --agent codex --workspace example-workspace` selects a
public workspace slug; omit `--workspace` to inherit the known managed
parent's workspace. A plain-shell start is unassigned by default. Origin
captures the managed caller's session id and machine automatically, including
console starts relayed to another host.

Tag an existing long-running session without restarting it:

```bash
agent-session workspace set SESSION_ID example-workspace --format json
agent-session list --format json
agent-session command SESSION_ID --format json
```

The list/command session view exposes `origin: {"parent": null}` and
`workspace: null` when unassigned. Use only public, non-secret slugs: 1–64
lowercase ASCII letters/digits, single hyphen or dot separators, alphanumeric
ends. Invalid values return `workspace-invalid` with a fix-it command. Resume
and account handoff preserve both fields. See the
[session record contract](../specs/session-lineage-work-v2.md#origin-and-workspace)
for cross-host inheritance and nullable JSON details.

## Operator-attested launch role

The trusted non-session launcher can attest the role of a new supervisor:

```bash
agent-session start --agent codex --forge-initiator operator --role steward --attest-role
```

Both `--forge-initiator` and `--role` are required. The attestation belongs to
that session alone; every managed child, including a new-root local or Console
launch, loses it. Choosing an ordinary role label does not grant attested role
authority. Managed callers and generic HTTP cannot assert provenance. Resume
cannot add it to an existing session; launch each replacement explicitly.

Read `agent-session broker identity --session SESSION_ID --format json` with
the session's own broker capability and current runtime incarnation. The
binding's audit tuple identifies who attested (`initiator`, the configured
operator-launcher identity), when (`session_created_at`), which role
(`attested_role`), and which session/runtime (`session_id`,
`session_incarnation`). The attestation is created with the session record and
is immutable. No attested-role field means no operator-attested authority.

This uses the existing same-OS-user trusted-launcher boundary. It does not
defend against a same-user process deliberately removing its managed environment,
replacing the broker executable, or modifying the private registry. It provides
no credential isolation. See the [launch-context contract](../specs/session-lineage-work-v2.md#forge-launch-context).

## New managed record from a provider conversation

For an agy conversation with a stopped managed source or a private archive,
use `agent-session start --agent agy --resume PROVIDER_SESSION_ID`. Add
`--check-resume` for a read-only admission check. Omit the initial prompt.
The [agy provider](../specs/agy-provider-design.md#transcript-and-resume)
loads the original conversation in its recorded workspace and home before
accepting a follow-up.

Use these commands for a retained, account-bound Codex or Claude source.
They also cover [guarded Codex deletion](#recovery-evidence-for-guarded-codex-deletion)
on the local CLI and deleted Claude sources with an explicit broker account.

```bash
agent-session start --agent codex --resume PROVIDER_SESSION_ID --check-resume --format json
agent-session start --agent codex --resume PROVIDER_SESSION_ID --account ACCOUNT --format json
agent-session start --agent claude --resume PROVIDER_SESSION_ID --check-resume --format json
agent-session start --agent claude --resume PROVIDER_SESSION_ID --account ACCOUNT --format json
```

`--resume` creates a new managed ID and retains the exact provider conversation
ID. It uses the shared import resolver and canonical provider metadata:
Codex uses `resume ID --cd CWD --no-alt-screen`; Claude uses `--resume ID`
without a conflicting generated `--session-id`. Ordinary workspace, parent,
role, work refs, title mode, provider arguments and initial prompt behavior apply.
Reserved raw resume/session arguments remain refused.

`--check-resume` requires `--resume` and is read only. It does not create a
record, runtime, prompt or lifecycle/Console operation, read prompt files or
materialize credentials. It checks exact conversation history under the
original broker account's config root, the requested cwd, every matching managed
source's account and stopped runtime, ownership, pending effects and auth
quarantine. A managed session directory without a `session.json` is skipped with a
`warning:` line on stderr; a present but unreadable or invalid record still
refuses with `resume-source-unknown`.

On the registered host, an unfinished stop can still pass admission. The
exact tmux name must be absent. Each launched runtime and every retained
prior process boundary must be verified stopped, including by evidence of a
previous boot where available. If the record lost its runtime identity, the
private broker must supply a valid copy matching the session, launch,
generation and digest. The same exit checks apply to that copy. An active
broker with a fresh heartbeat, a busy source lock or a live tmux target
returns `resume-source-live`. Conflicting identities, a surviving process
after tmux exits or an inconclusive probe return `resume-source-unknown`.

When stop metadata is incomplete, successful checks and starts report the
observed gaps in text and in `data.stop_gaps`. The list contains each
applicable value once and is omitted for a clean stop.

| Value | Observation |
| --- | --- |
| `broker-active` | The broker still reported ready or degraded after runtime exit. |
| `pending` | Termination was pending. |
| `freeze-pending` | The freeze step was pending. |
| `identity-missing` | The record lacked its runtime identity. |
| `identity-unreadable` | The record's runtime identity could not be decoded. |

These observations do not settle a stop, thaw a process or revoke a broker.
Start repeats admission after preparation under the conversation and source
locks and holds them through launch. A successful check grants no permission
to skip those checks. Cross-host moves still require their signed stop proof.

When you resume or restart the replacement by its managed ID, the same exit
checks run again for other Claude or Codex records bound to that conversation.
The original record can stay in place, even if its runtime identity is missing
or unreadable. The replacement must still meet its own lifecycle checks.

For retained sources, an omitted account resolves from the unique original
binding; `--account` cannot rebind that source to another account. Missing or
ambiguous account/ownership evidence refuses; the host login is never a
fallback. A queued or failed Claude switch requires an explicit selection of the
bound account to cancel it; otherwise admission returns
`resume-account-transition-pending`. Read-only checks never settle an intent.

For a retained Codex source, the broker binding must have been applied to
the source runtime. When control disconnects, the binding becomes `pending` and
live input stays blocked until the control rebinds. If the runtime exits
before reconnecting, resume can use the saved proof only when its launch ID,
account and binding revision still match and the runtime is proven stopped.
Every matching source must agree on the original account, provider root and
cwd. A queued, applying or failed switch still blocks resume.

A pending binding without proof of prior application returns
`resume-source-unknown` with reason `codex-binding-unproven`. An explicit
`--account` cannot supply that proof. Use `agent-session resume <id>` with
the existing managed session ID to reapply the account on a new runtime.

The Codex broker must still list the selected account. The target Codex must
advertise the ordinary app-server account capability. Checks probe it without
preparing socket directories or resolving credentials. Start prepares the
runtime and binds the same account. The daemon waits for that binding before
delivering a deferred bootstrap prompt. Codex checks emit the four required
data fields below with `agent` set to `codex` and optional `stop_gaps`. Deleted Codex sources
cannot establish original account authority from shared rollout history alone.

After a managed Claude source is deleted, an explicit account selects the execution
account. Recovery requires the broker's read-only `history-root`
verb to resolve its existing configuration root and declare the history scope
as `account` or `shared`. Exactly one matching `PROVIDER_SESSION_ID.jsonl` file
must exist under that root's projects history; each project directory is probed
for that one filename rather than scanning every transcript. Shared history may be reached
through a broker-authorized symlink; it does not establish original account
ownership. Missing or duplicate history refuses, and no alternate account root
is searched. Older brokers without this verb or its scope field return
`resume-unsupported`, with no materialization fallback during checks.
Auth-quarantined sources continue through the existing recovery flow in
[#3005](https://github.com/sympoies/nils-cli/issues/3005).

A successful JSON check retains the v1 envelope and its four required data
fields. `history_scope` is an optional additive v1 field, emitted consistently
by this implementation for retained and deleted Claude sources. Consumers must accept
it when present; its absence in an older response does not establish a history
scope:

```json
{
  "schema_version": "cli.agent-session.resume-preflight.v1",
  "ok": true,
  "data": {
    "agent": "claude",
    "provider_session_id": "00000000-0000-4000-8000-000000000007",
    "machine": "example-machine",
    "account": "original",
    "history_scope": "account"
  }
}
```

Relays preserve a valid target-reported `history_scope` (`account` or `shared`);
an absent value is not authority to guess a history root.

Responses exclude absolute paths, credentials and history content.
For confirmed absence, `resume-history-missing` lists the locations searched
in `error.hint` relative to the selected config root.
Claude probes `projects/*/<id>.jsonl` for the exact conversation. Codex
checks the canonical UTC day when encoded in the ID, then searches
`sessions/**/*.jsonl` within its scan limits. An inconclusive search
returns `resume-source-unknown`.

A supported refusal has `ok:false`, one of `resume-history-missing`,
`resume-account-mismatch`, `resume-source-live`, `resume-source-unknown`,
`resume-account-transition-pending` or `resume-unsupported`, and `error.details` with `session_created:false` and
`safe_to_retry:false`. Malformed conversation IDs and unsupported capability
return `resume-unsupported`. An older CLI's parse/schema failure is distinct from
this supported rejection. `resume-account-transition-pending` requires an
explicit bound-account selection or recovery of the existing account transition;
Console preserves that code and its terminal pre-create details.

For Console `resume-unsupported` preflight refusals, `error.details.reason`
is one of the following when a transport or binding branch supplies it:
`daemon-route-missing`, `daemon-answer-unreadable`, `preflight-schema-mismatch`,
`preflight-binding-mismatch`, `relay-config-missing`, `relay-request-invalid`,
`console-route-missing`, or `console-answer-invalid`. The public error code
remains `resume-unsupported`, with `session_created:false` and
`safe_to_retry:false`. Reasons contain no upstream response content or credentials.

Start rechecks admission under conversation and source locks before creating its
record, including after credential preparation. It rechecks the resolved root,
exact history and every remaining matching source, including sources that first
appear during preparation. A prior successful check grants no admission lease.
The source runtime remains stopped. An explicitly selected bound account may
settle a pending switch only after final admission succeeds, while its source
and conversation guards remain held. Failed final admission leaves that intent
unchanged. Resuming an old managed source or importing that same
conversation also refuses while another managed writer exists. Auth quarantine
continues to belong to the existing recovery flow. Start success uses
`cli.agent-session.start.v1` with the new managed ID at `data.session.id`.

Console starts use the same admission contract on the selected target:

```bash
agent-session start --agent claude --via-console --machine TARGET --resume PROVIDER_SESSION_ID --check-resume --format json
agent-session start --agent claude --via-console --machine TARGET --resume PROVIDER_SESSION_ID --account ACCOUNT --format json
```

The authenticated read-only path is separate from Console start: the CLI calls
`POST /sessions/{caller}/resume-preflight/v1` on its local daemon, which binds
its current caller incarnation and calls Console's
`POST /api/coordination/resume-preflight/v1`. Console checks its owning principal
and target grant before forwarding the prompt-free `session` request to the
target daemon's authenticated `POST /resume-preflight/v1`. The relay request
carries `source_session_id`, `source_incarnation`, `machine`, and `session`;
the session carries `agent`, `resume`, and optional `cwd`, `account`,
`agent_profile`, and `agent_args`. Every hop checks the exact preflight schema
and target/conversation/account binding. No check creates an operation, writes
an authentication audit, reads a prompt, or materializes credentials.

Resumed CLI starts use `POST /sessions/{caller}/console-resume/v1` on the
origin daemon. This distinct route refuses on older origins. It reaches the
operation receipt before any provider preflight: replay returns the retained
result even when the created conversation is now live or a later preflight is
unavailable. First submissions still check the target through the read-only
Console preflight before submitting a create, and target creation rechecks
admission under the conversation and source guards.

A Console start forwards `session.resume` and the resolved `account`
through ordinary owner, origin/workspace, lineage, work, role, title, provider
arguments and prompt handling. It also carries `session.resume_account_explicit`,
a boolean derived from the original requested account before resolving that pin.
An omitted account sets it to `false`: a pending switch queued after preflight
must still refuse at final admission without changing the source intent.
An explicit bound-account selection sets it to `true`, preserving deliberate
cancellation. An inferred pin also cannot authorize deleted-source recovery if
the retained source disappears after preflight. Both cases retain the
resolved-account equality check.

Relays preserve this boolean, including `false`; it is not a preflight field. A present
nonboolean value or a flag without `resume` refuses. Direct target clients that
omit the flag retain the explicit selection semantics of `account`.

The origin daemon retains its at-most-once
operation receipt and checks the target before submission. Console must send
resumed creates to **`POST /sessions/resume/v1`**, which performs final guarded
admission through ordinary start. It must never send `resume` to unversioned
`POST /sessions`: an older daemon could ignore an unknown field. Unsupported
origin, Console, or target capability refuses without a fresh-start fallback.
Terminal admission refusals retain `session_created:false` and
`safe_to_retry:false`, including when their operation is replayed.

Console support requires both the daemon routes and the matching Console relay
implementation; installing only one side does not enable the path.
Unsupported profiles continue to return `resume-unsupported`.
[#3011](https://github.com/sympoies/nils-cli/issues/3011) defines canonical Codex
resume. Disposable real-provider recall and Console ownership/role acceptance
remain a separate release acceptance gate under
[#3007](https://github.com/sympoies/nils-cli/issues/3007).

## Send input and glance

`send` pushes input to a live session: literal text (`--text` /
`--text-stdin`) and/or repeatable named or single printable keys
(`--key enter|escape|backspace|c-c|up|down|left|shift-left|right|tab`, or `--key s`), so
codex/claude approval prompts and terminal editing remain usable from a phone.

- Text is pasted with bracketed-paste markers (`tmux paste-buffer -p`), so a
  multi-line message stays one prompt with its line breaks.
- Text without `--key enter`, or with other keys, only types; `--key` alone
  presses keys as before.
- `send` bumps `updated_at`, so `list` orders by real control-plane activity.
- Unguarded `send` is not idempotent: keystrokes are delivered before the command
  returns, so a retry after a mid-delivery failure can re-send. Callers that
  auto-retry should account for this.

A printable key always requires verified idle activity, even without
`--require-idle`. Busy or unknown sessions are refused before typing. Named
keys keep their existing dialog/interrupt behavior.

For a session-only model change, inspect the provider's picker with `glance`,
navigate with named keys, and type the session-only shortcut it advertises:

```bash
agent-session glance <id> --tail 40
agent-session send <id> --require-idle --text /model --key enter
agent-session glance <id> --tail 40
# Navigate the displayed model/effort choices in separate guarded sends.
agent-session send <id> --require-idle --key down
# Only when the displayed picker advertises s for this session only:
agent-session send <id> --key s
agent-session glance <id> --tail 40
```

Verify the resulting model and effort from the final provider display. In
pickers that advertise `s` for this session only, `enter` may instead save a
default; use it only when that persistent change is intended. If the provider
version, picker shortcut, scope, or resulting settings cannot be verified, stop
without confirming. This is the printable-key alternative for model switching;
there is no automatic `set-model` command or provider-version support claim.
For current Claude picker scope behavior, see the provider's
[model configuration documentation](https://code.claude.com/docs/en/model-config#setting-your-model).

Managed Claude sessions disable agent view on launch. If a pane was already
running during the upgrade, it can still switch conversations through agent
view without a hook reporting the change. Guarded sends and mailbox wakes
continue in that pane unless a switch is observed. Return to the bound
conversation and run `agent-session restart <id>` to apply the launch setting.
The upgrade never restarts sessions automatically.

For opt-in continuation guards and persisted at-most-once keys, use the
[Send v1 contract](../specs/send-v1.md). Guarded submissions verify exact input
and press Enter at most once; the retry behavior below applies to unguarded
sends.

`--text`/`--text-stdin` followed by exactly `--key enter` is a prompt
submission. For a Codex read-only conflict or an app-server `/resume <id>`,
see [Codex conversation switches](../specs/send-v1.md#codex-conversation-switches).
Automatic mailbox wakes wait while the sender confirms the switch. They
resume against the active binding on success, timeout or sender exit.
Otherwise, `send` reads the pane back and reports
`data.submission = { outcome, enter_presses }`, plus `open_dialog` when a
recognized dialog is what the pane shows after the submitting Enter:

- `submitted` means the text left the Claude Code or Codex composer, or an
  accepted Enter was followed by verified absence of the exact terminal runtime
  (for example, after `/exit`). A failed pane read alone does not confirm exit.
- `queued` means Claude Code queued it behind a running turn ("Press up to edit
  queued messages").
- When the text is still in the composer, `send` presses Enter once more,
  unless the session is `needs_input` or the pane shows a dialog.
- If the text is still there after that, `send` fails with `send-submit-stuck`
  (`error.details.outcome = "stuck"`) and leaves the text in place. The text
  has already reached the pane, so do not resend it: `glance` the session or
  clear the composer first.
- `unverified` means the pane could not prove either way: another provider, an
  unrecognized layout, a dialog, or a first line that looks like a numbered
  choice (`1. …`). When the dialog is a positively recognized selection menu,
  `submission.open_dialog` names it (currently `"selection-menu"`).

Claude approval attention on the session's Claude Code 2.1.317 binary requires
`permission list` and `permission answer`; terminal sends are refused with
`claude-permission-hook-required`. A known version outside that fence permits
one guarded dialog key; text and batches remain refused, including with
`--allow-blocked`. An unreadable version refuses retryably; retry rechecks the
binary, or answer at the attached terminal. Refresh managed hook setup before
the upgrade. See the [permission answer contract](../specs/session-runtime-v1.md#claude-permission-answers-3687).

For a live Claude Code 2.1.354 plan prompt, dismiss with
`agent-session send <id> --key escape`. To review and approve the plan or
answer a clarification, use `agent-session attach <id>`. A successful send
records the key attempt. Check the terminal to confirm dismissal.

For other dialogs, while a session is `needs_input`, its pane belongs to a provider approval or
question dialog, not to a prompt box. The routes that write to the pane refuse
input carrying literal text with `agent-blocked` before anything reaches the
terminal. Named special keys stay admitted, because that is how the dialog gets
answered, and `send --allow-blocked` is the deliberate opt-in for typing into
the dialog's own field. Printable `--key` values remain refused in this phase,
even with `--allow-blocked`, because they always require idle admission.
Routes that do not touch the pane, such as a Codex
app-server prompt, are unaffected. This is a safety default rather than an
authorization boundary: the attach socket remains an interactive terminal. The
[Serve API v1 blocked-input contract](../specs/serve-api-v1.md) has the
per-route table and the exact codes.

Codex `/new` can open a worktree selection menu (`› 1. Use current Git
worktree …` / `2. Create new Git worktree …` / `enter select · esc back`).
While that menu is open an unguarded literal-text send is refused with
`send-dialog-open` (`details.dialog = "selection-menu"`, `safe_to_retry: true`)
before anything reaches the pane, because the menu takes no typed text and
Enter would answer the highlighted entry; guarded sends and automatic mailbox
wakes keep their existing `send-composer-unobservable` refusal.

Named special keys stay admitted and are how the menu gets answered:
`--key up`/`--key down` move, `--key enter` selects, `--key escape` backs
out. A send whose Enter opened the menu returns `outcome: "unverified"` with
`submission.open_dialog: "selection-menu"` — the menu is still open, so the
new conversation is not ready until the menu is answered. A `/new` that opens
no menu keeps its ordinary result.

`glance` returns the recent pane tail plus live status as a JSON contract for
dashboard tiles (cheaper than a full attach).

## Clear a conversation in place

`clear <id> --expect-idle --format json` clears an idle interactive
conversation in place: Codex uses native `/new` through its managed app-server
TUI, Claude Code uses `/clear` plus the paired `agent-hook` clear receipt, and
agy starts a fresh conversation on the live ACP bridge connection (a second
`session/new`; runtimes without the `agy_clear_v1` capability refuse as
`agy-clear-unsupported` until stop and resume with the upgraded runtime).

- It preserves the managed session/runtime identity, records the new exact
  provider resume ID, and resets the turn snapshot.
- It returns `old_provider_session_id`, `new_provider_session_id`, `changed`,
  and `support`.
- Idle admission is mandatory with or without `--expect-idle`; busy, blocked,
  starting, unknown, stopped, and unsupported sessions are refused.
- `--wait-idle <seconds>` (1 to 120) waits for verified idle and an empty
  composer instead of refusing at invocation. A waiting Claude Code clear can
  follow one runtime relaunch before submission if the managed session and
  provider conversation remain the same. It rechecks idle and input safety
  within the original wait. `--initial-prompt-file <path>`
  submits one UTF-8 prompt to the confirmed new conversation. Both options, the
  mailbox and composer checks they change, and the clear receipt are in the
  [turn-state contract](../turn-state-contract.md#conversation-transitions).
- `--timeout` bounds clear confirmation (default 15 seconds). A confirmation
  timeout is not success and must not be blindly retried: inspect the native
  prompt/dialog and use `rebind <id> --format json`. `rebind` covers Codex
  and Claude Code only.
- The agy refusal codes mark different states: `agy-clear-unavailable` means
  the bridge refused before switching, the record is unchanged and a refused
  attempt's late frames are dropped, so a retry is safe. The exception is a
  failed login reload before the switch: it closes input, every retry and
  send is refused, and the recovery below applies.
  `agy-clear-unconfirmed` means the bridge may have switched while the record
  still names the old conversation. A retried `clear` confirms only when the
  bridge had not switched; a persistent `conversation-state-changed` refusal
  means it had. Recovery: stop the managed session, then `agent-session
  resume` it, which loads the recorded conversation.

## Rebind a stale provider binding

`rebind` repairs stale provider bindings without clearing again.

- Codex requires a provider-verified idle thread and either a runtime-bound
  native observation or one unambiguous loaded primary thread; ambiguous loaded
  threads are refused rather than selected from history.
- Codex also requires a live proxy advertising conversation-rebind support. An
  older already-running proxy is refused before terminal input: stop and resume
  the same managed session through the upgraded installation first.
- Claude requires a runtime-bound clear or resume hook receipt and an idle
  snapshot, and the matching `agent-hook` binary on the launch and resume PATH.
- After a managed clear that timed out, `rebind` also keeps the
  [continuity chain](../specs/coordination-federation-v1.md#owned-provider-lifecycle-continuity).
- A conversation that another live managed session is bound to is refused with
  `conversation-live-elsewhere`. Stop that session first, or resume the previous
  conversation in the provider.
- agy has no rebind path: its in-place identity change happens only through
  `clear` on the live bridge.
- Rebinding older proxy process state or selecting among ambiguous unobserved
  threads is unsafe; neither is inferred from transcript order.

Raw provider IDs remain private lifecycle metadata; activity events continue to
use projected identities. Native primary clears and a `/resume` in Claude or Codex
are also observed automatically, in Codex tmux mode with the next prompt; a `claude --resume` inside a tool call is not, because
its process runs outside the managed pane's terminal session. Auxiliary threads and compaction do not rebind the managed
conversation. The next provider turn and a later `resume` use the new ID. The
[turn-state contract](../turn-state-contract.md#conversation-transitions)
defines the observation and recovery rules.

## Unexpected provider exit

A provider quit or interrupt without a successful control-plane stop leaves the
managed session and its exact conversation available for explicit recovery.
`agent-session list` shows the exit reason and a
`Resume: agent-session resume SESSION_ID` action when resume metadata is valid.
`agent-session command SESSION_ID --format json` includes the same structured
metadata; text `command` keeps its existing attach-command output. There is no automatic relaunch; repeated reads cannot create a restart
loop. A provider-side quit may be intentional, so recovery requires this action.

Session JSON adds `runtime_exit` for the current stopped runtime generation:
`code` and `signal` (nullable), `reason`, `unexpected`, `observed_at`, `message`,
and optional `recovery`. Reasons are `provider-exited`, `app-server-close`,
`runtime-disappeared`, and `runtime-stopped`. The recovery object carries
`label: "Resume"`, the CLI `command`, and the existing HTTP action
`method: "POST"`, `path: "/sessions/SESSION_ID/resume"`. API consumers can
render the reason beside that action. Existing Console rendering is unchanged.
A successful explicit stop suppresses this unexpected-exit recovery offer.

The launcher supplies the observed shell status (for example, 130 after a
SIGINT handler exits). A shell status alone cannot distinguish a signal from an
explicit exit with the same status, so the signal stays null unless known.
A known process code or signal takes precedence over earlier app-server control
closure; `app-server-close` is the fallback when process status is unavailable.
Missing evidence stays null; provider output is never copied into the public
reason. The board advertises `runtime_exit.v1` and carries the same bounded
metadata. A running or replaced generation omits the prior exit.

Resume still uses all existing locking, exact identity, profile, and stopped
runtime checks below. A recovery offer is not proof that those checks will pass.

## Bind a resume or restart to an inspected runtime

Read `session_incarnation` for the target session from
`agent-session list --format json`. Pass that value to either command when
the recovery decision applies only to the inspected runtime.

```bash
agent-session resume <id> --expected-incarnation <incarnation> --format json
agent-session restart <id> --expected-incarnation <incarnation> --format json
```

Both commands recheck the recorded launch ID under the session lock, even
for a running resume or a forced restart. A missing or different ID returns
`session-incarnation-conflict` (exit 65) before any provider input, stop or
launch. JSON `error.details` includes `id`, `expected_session_incarnation`
and `actual_session_incarnation` (null if unavailable). Inspect the session
again before deciding whether to retry.

A match preserves the usual lifecycle checks. A stopped session can resume
using its last recorded ID. A successful relaunch assigns a new ID. Omit
the option for manual operation without a prior observation.

## Resume a stopped runtime

`resume` recreates a missing tmux runtime only when the session has exact
provider resume metadata; it never resumes the latest provider conversation
implicitly.

- The managed Codex `UserPromptSubmit` dispatcher retains the exact conversation
  ID in the session's resume metadata after the runtime admits the matching
  prompt activity. The activity journal uses runtime-scoped digests. A
  completed turn by itself can establish idle activity even when no exact ID
  was retained. A confirmed stopped session without exact identity returns
  `session-not-resumable`. When the dispatcher cannot confirm capture, it
  reports `codex-resume-identity-capture-failed` and allows the admitted turn to
  continue. The warning is available in the local `agent-session diagnose`
  observation summary.
- Tmux probe timeouts and server-shutdown uncertainty are retried for up to two
  seconds while holding the session record lock. A confirmed running runtime is
  a no-op; confirmed absence proceeds through the stopped-runtime checks below.
  Persistent transient uncertainty returns `session-status-unknown` with
  `retryable: true` and `next_action: retry-resume`. Other probe failures, such
  as a missing executable or denied socket access, return the same code with
  `retryable: false` and `next_action: inspect-tmux`. Neither launches a replacement.
- Runtime metadata is persisted before launch so hooks see the new generation,
  and the immutable tmux session/pane identity is persisted before a successful
  start or resume returns.
- Resume first proves the current and every retained prior launch identity
  stopped, so a surviving provider process cannot be hidden by a new runtime
  generation.
- An older stopped record without that proof returns the same non-retryable
  manual-verification action as deletion; only a generation durably marked as
  never launched can resume without a runtime identity.
- If tmux launch fails, resume attempts to restore the prior record and
  activity only after verifying any replacement stopped. An unverified
  replacement or a failed record restore can leave the new generation in place.
- A provider that just exited cleanly leaves its last coordination heartbeat
  fresh for up to 30 seconds. Once its own `broker stop` has stopped that
  incarnation and the registry proves its runtime stopped, resume expires the
  beat instead of refusing the relaunch as a live prior incarnation.
- An abrupt external kill can skip that broker cleanup. On macOS, absence of
  the process group alone cannot authorize replacing an unrevoked broker;
  resume may return `coordination-runtime-unverified` after tmux absence is
  confirmed. Follow [operator recovery after an external runtime stop](../specs/session-coordination-v1.md#operator-recovery-after-an-external-runtime-stop)
  to preview and apply `broker retire-stopped` for the exact incarnation, then
  resume the same session ID. Every retirement proof must pass, including stale
  heartbeat evidence; repeated resume does not bypass them. Prefer `restart`
  below when applying launcher changes to a live session.

### Recover a stopped runtime with a populated cgroup

On Linux, `session-termination-failed` with reason `process-still-running`
means resume kept the session metadata and refused to launch over its old
process boundary. The error includes the recorded cgroup and each visible
survivor's PID and executable name when available. A detached member belongs
to a different POSIX session from the verified pane. An incomplete process
inventory cannot establish that the boundary is empty. A process can occupy
this boundary without carrying the session ID in its command or environment.

1. Confirm tmux is stopped with `agent-session glance <id>`. Have the runtime
   owner inspect the reported cgroup from the original host and process
   namespace. Read `cgroup.events` and `cgroup.procs` for the reported scope,
   including `cgroup.procs` in its child cgroups. If the scope is populated
   with no visible members, have the owner inspect it from the namespace
   that manages the scope.
2. Verify each survivor's current PID, start time, executable, and membership
   before acting. For an SSH connection-sharing master, ask its owner to run
   `ssh -O stop -S <socket> x` and wait for existing connections to finish.
   Use the owning service's normal shutdown to stop a session-owned leftover.
   The owner of an unrelated occupant can move it to its own scope.
   Leave unidentified processes alone. Keep the session
   record and its boundary metadata for the retry.
3. Once the scope reports `populated 0` or its trusted removal can be
   verified, run `agent-session resume <id> --format json`. Resume checks
   exact tmux absence and every recorded boundary again, including any
   captured process that moved out of the scope. If the owner cannot resolve
   a populated scope, keep the session stopped until the owning service or
   host has a scheduled shutdown and retry after it returns.

## Restart onto the installed provider

`restart` relaunches a running session in place, for example after the
provider binary was upgraded on disk. The session id, provider conversation,
tmux runtime name, mailbox, and routing stay the same; the runtime gets a new
incarnation that runs whatever provider binary is installed now.

```bash
agent-session restart <id> --format json
agent-session restart <id> --force --stop-timeout 30 --ready-timeout 60
```

- Admission requires the same verified idle prompt and empty composer as a
  guarded idle send. A busy or unverified session returns
  `restart-session-not-idle` and is left running. An exact mailbox
  notification submission already in progress refuses the restart before
  anything is typed. For Claude Code, a footer showing running background
  tasks or monitors also returns `restart-session-not-idle` before `/exit`.
- A session whose provider shows another conversation than the bound one is
  refused with `conversation-switch-unfollowed`, also with `--force`. The error
  names the reason and the next action.
- A restart also refuses before anything is typed while the relaunch could not
  open the bound conversation, because another managed session is bound to it
  and is not proven stopped (`resume-source-live`, `resume-source-unknown`).
  An account switch keeps its queued intent with the same code.
- On Linux, restart checks the session’s recorded tmux spawn cgroup and
  its descendants before typing or stopping anything. Processes in the pane’s
  POSIX session can use different process groups. Shared Codex daemons need
  independent ownership evidence. Any other detached member causes
  `restart-detached-processes`. The original runtime stays running.
  An incomplete inventory, stale pane identity or interrupted termination
  returns `restart-boundary-unverified`. Resolve the uncertainty before retrying.
- For an SSH connection-sharing master, ask its owner to run
  `ssh -O stop -S <socket> <destination>` to stop accepting new connections.
  Wait for existing connections to finish and the master to exit, then retry
  `agent-session restart <id>`. A master may carry other work.
- These checks also apply to `--force`, running startup recovery and automatic
  account restarts. If a helper detaches after the check, forced restart targets
  only the verified tmux session. It never freezes or signals the entire scope.
  When the session is confirmed stopped and a survivor prevents relaunch,
  clear the old boundary and run `agent-session resume <id>`.
- Before the exit command, the restart fences the incarnation: new
  notification attempts and `send` input (`session-restarting`) are refused
  until the old runtime is stopped. A second restart of the session while
  one is in progress returns `restart-in-progress`.
- An admitted session gets the provider's own exit command (`/exit` for
  Claude Code, `/quit` for Codex). A provider still running after
  `--stop-timeout` seconds is left running with `restart-exit-timeout`; only
  `--force` terminates it through the verified stop path, and `--force` on an
  unverified session terminates without typing anything. `--force` never
  overrides identity: a pane that does not prove the session's runtime returns
  `restart-identity-unverified`, and an in-progress notification still refuses.
- During the stop wait, a non-forced Claude restart uses Escape on the
  recognized background-work exit dialog to stay in the same session. Once
  the composer is visible again, it returns `restart-exit-dialog` with outcome
  `not-restarted`. On the unsent feedback draft prompt, Escape discards the
  draft and exits. The restart continues after verifying the exit. Feedback
  is never sent. If the dialog's resolution cannot be verified within the
  stop wait, restart returns `restart-exit-dialog-unresolved` with the dialog
  type in `cause`.
- A runtime another operation replaced during the exit wait is kept and
  reported as `restart-superseded`. A session record another writer holds for
  longer than `--stop-timeout` after the exit returns `restart-stop-failed`.
- The stopped incarnation is retired before the relaunch; a heartbeat that
  cannot be proven stale is waited out for a bounded time.
- The relaunch resumes the exact provider resume metadata, then waits up to
  `--ready-timeout` seconds, every observation included, for the provider to
  report an idle prompt. In plain tmux mode, Codex can show an empty composer
  before the first turn hook. Restart waits for the resume indicator to clear
  and the replacement to show an empty composer with a status footer. It
  sends no prompt and leaves turn state unchanged.
- A failed Codex startup without provider resume metadata can instead restart
  fresh when an explicit replacement account is queued and activity remains
  `starting` without a current turn or attached identity. A running startup
  must prove runtime identity, an empty composer and an unambiguous quiescent
  app-server before verified termination; a stopped startup still requires
  verified teardown. No prompt is replayed. Existing conversations keep their
  exact resume identity. See the [account recovery acceptance recipe](codex-account-recovery-acceptance.md).
- Success returns an `agent-session.restart.v1` receipt with the old and new
  incarnation, generation, pane pid, and provider version, plus timestamps
  and `stop_method` (`provider-exit` or `terminated`). A Claude launch without
  the native notice module also reports `native_notice` with its reason in
  restart, resume, board, and glance output. The provider version is
  probed from the installed binary; an old version is known only for a runtime
  that a previous restart launched.
  `provider_session_id` is null while a fresh recovery has no identity and
  contains the newly observed identity on readiness. Existing resume receipts
  retain their original provider session id. Codex readiness also requires the
  selected account bound to the replacement incarnation with no pending intent.
- Every failure after the exit command returns a receipt. A confirmed
  `restart-exit-dialog` rollback leaves the composer available. Failures that
  need recovery include a command in the error details. Use
  `agent-session resume <id>` when the session is stopped
  (`restart-relaunch-failed`, `restart-prior-incarnation-live`, or a
  relaunched provider that exited).
- A `restart-stop-failed` with a `session-termination-failed` cause includes the
  stop probe's survivor diagnostics. The JSON error includes the underlying
  reason, retryability, and action in `error.details.termination`.
  For a stopped tmux session, follow the
  [populated cgroup recovery](#recover-a-stopped-runtime-with-a-populated-cgroup)
  and retry with `resume`. For an unverified tmux state, a record-lock
  failure, `restart-exit-timeout`, `restart-exit-dialog-unresolved`,
  `restart-superseded`, `restart-post-launch-failed`, or `restart-not-ready`,
  use `agent-session glance <id>`.
- A session cannot restart itself: the stop would end the command.

For queued Codex account repair, native idle admission also supports a session
whose activity phase is still `starting`. Only restart's sealed exit command
may run before the queued account is bound to the replacement runtime. See
[Codex account recovery acceptance](codex-account-recovery-acceptance.md) for
startup recovery and a disposable idle fixture without a model turn.

Retired orchestration registries and sidecars are ignored. Session records
retain unknown metadata through ordinary rewrites without projecting it or
restoring mode authority. Retirement does not migrate or delete durable state.

## Hand over a domain coordinator

The [domain handover specification](../specs/domain-handover-v1.md)
defines the managed command forms and refusal codes. They require the
reviewed daemon and relay implementations. On a forward-only installation
`rollback_available` is false and **mail cannot be returned**. Defer any
move that requires rollback until all participants support it.

Managed handover starts disabled. The operator must
[declare the participants](../specs/domain-handover-v1.md#participants-and-coverage)
and prove that excluded machines cannot hold or acquire a child unnoticed.
Follow the [activation sequence](../specs/domain-handover-v1.md#deployment-and-implementation-acceptance).
Before activation, back up the authority's journal and verify recovery
through the last decision. Keep the backup current.
For a container mount the designation directory read-only. Verify the
service can read a replacement and observes revocation without restarting.
Revoke before changing stage or expanding membership. Preserve the journal.
Never remove an offline participant to finish.

Have the operator [designate the current coordinator](../specs/domain-handover-v1.md#current-coordinator)
again after each coordinator resume. Save the handover ID, exact runtimes
and each request ID before sending. Retry unanswered calls and
`handover-in-progress` unchanged with the same request ID.

Verify that neither session has a parent, even if operator rules allow
one. On [`role-requires-root`](../specs/domain-handover-v1.md#endpoint-parents)
before binding, no reservation or fence remains. After binding, keep the
handover open and reconcile conflicting effects. On the named endpoint's
host an authorized operator can clear its parent with
`agent-session lineage set-parent ID --clear --if-revision N`. Use the
current parent revision and add a fresh `--request-id` for lifecycle
enforcement. Verify both sessions have no parent and retry the pending
step in the same direction. If repair fails, keep the step pending.

On preview or first forward apply, `handover-evidence-unavailable` with cause
`endpoint-unsettled` means the [starting endpoint checks](../specs/domain-handover-v1.md#starting-endpoints)
failed. No pair was bound. Resolve any pending resume on the affected
host under existing authority.

- For the predecessor, inspect its full ID, creation time and current
  incarnation, then [resume that same session](#bind-a-resume-or-restart-to-an-inspected-runtime).
  Verify the new launch succeeded. Check that
  `agent-session broker status --session ID --format json` shows its
  incarnation and generation, ready state, available capability and fresh
  heartbeat. Stop it again under existing authority and retain the record.
  If it cannot resume successfully and stop cleanly, it cannot use managed
  handover.
- For the successor, verify a successful launch and matching ready broker
  and leave it running.

Refresh both identities and preview again with a new request ID. Never
change the selector to follow a mismatched broker.

If the successor resumes, or the predecessor resumes during rollback,
reconcile outstanding effects and use the
[verified current incarnations](../specs/domain-handover-v1.md#endpoint-resumes)
with fresh request IDs under the same handover. Never substitute a new session.
After a failed resume, check the [resume exit table](../specs/domain-handover-v1.md#resume-exits).
A restored record permits a retry at the failed generation with a new
launch ID. A kept record requires the next generation. Before broker
replacement, mail stays at the previous broker even if the record
advanced. After replacement, carried mail stays at the failed broker
even if the record was restored. On same-boot macOS a retry needs the
retained evidence for the actual broker whenever the two differ.

If settlement is pending, restore access to the owning daemon's
independent launch evidence or have it capture the exact live launch.
Finish native termination and verify exit before the daemon clears the
termination marker. For a launch that never happened require native
non-creation proof. Never follow a retry-delete hint to clear a marker.
A reboot, empty process scan or operator statement cannot replace proof.
If the required evidence is lost and cannot be recovered, the error
says “Both sessions remain locked. Nothing was deleted.” Even manual
reactivation is unavailable. Keep both records and all fences in place.

If a conflicting command reports `handover-reconcile-required`, restore
the authority and [recover its decision](../specs/domain-handover-v1.md#mutation-and-recovery).
Never clear a reservation locally.

1. Disable [quota auto-resume](../specs/serve-mailbox-automation-v1.md#mailbox-delivery-and-automatic-recovery)
   on both sessions. Exclude both from [boot recovery](serve-daemon.md#recovery-after-a-host-reboot)
   and pause automatic restarts and account switches. Check that no such
   work is in flight. Keep automation off until verified predecessor
   deletion or completed rollback, including after forward completion.
   Verify the successor is ready. Have the predecessor handle ordinary
   mail from the successor before stopping it under existing authority.
   Retain its record. Preview `message transfer` and check the pair,
   eligibility and rollback support.
2. Apply with a fresh request ID and retry that ID to settle pending
   deliveries. Resolve blocked or rejected rows. The initial pass does
   not scan children. Preview `message transfer --final` without `--apply`
   for the list. Move each direct child with `lineage set-parent` and
   the supplied runtime and revision.
3. Apply `message transfer --final` with a new request ID for late mail.
   Repeat for new arrivals or remaining children. Require `complete: true`
   and `children: []` together. Retain the predecessor while rollback is needed.
4. To undo before deletion, have the successor handle ordinary mail from
   the predecessor, stop the successor, verify broker revocation and
   reconcile outstanding deliveries.
   Resume the original predecessor and verify its new incarnation. Swap
   endpoints, keep the handover ID, apply `message transfer --rollback`
   once logically and use `lineage set-parent --rollback` for the listed
   children. Replay the reverse pass to check both completion conditions.
   After a restart continue the same reversal with only outstanding work.

Decide on rollback **before resuming a stopped successor**. If rollback
is likely, leave it stopped and use its last successful launch. A failed
step cannot be an endpoint, even when the old record was restored.
After any failed step, including a record-only failure, repair the original successor,
resume it successfully under existing authority and stop it again before
rollback. If the predecessor fails to resume during rollback, repair and
resume that same predecessor and verify readiness before continuing.
If either required launch can never succeed, rollback is impossible.
Keep the handover open and retain both sessions, mail, journal and fences.
If the successor cannot start and settlement is proved, the operator can
[reactivate the predecessor](#reactivate-the-predecessor-without-rollback).

Before deleting the predecessor, the operator must pause placement changes
and competing writes across participants and have the current coordinator
[repeat the final apply](../specs/domain-handover-v1.md#before-deleting-p)
with a new request ID. Require a complete, empty result and keep writes
paused through [guarded deletion](#delete-only-an-already-stopped-session)
with the expected incarnation and unread check. No distributed fence spans
the scan and delete. A remote child restored in between can be orphaned.
If changes cannot be paused or the result is uncertain, keep the predecessor.

For `handover-evidence-unavailable` use the verified `machine` and `cause`
to restore the peer, align policy or repair scan coverage. Check `scan_error`
even on success. A null `children` value proves nothing. Keep the predecessor
and retry the same request after repair if the selectors are unchanged.
A delivery can already be committed.
For ordinary mail blocked by `message-forward-loop` follow the
[recipient recovery steps](../specs/domain-handover-v1.md#carries-and-blocked-mail).
Have the recipient handle returned copies and collected replies before
stopping if they would need onward transfer. Only the collected reply can
still return once under the original handover.

Replies to transferred copies go to the stopped predecessor. The final
pass collects admitted replies, including the successor's own verified
replies. After broker retirement a refused send stores nothing. Check
remote delivery status and send a new message to `forwarding.original_sender`
instead of replying to the copy.

### Reactivate the predecessor without rollback

Use this only after the successor's failed attempt has settled as
`failed-restored`, `failed-kept` or `failed-record-only`. One authorized operator coordinates
both hosts from outside managed sessions. This restores service on the
original predecessor P. It cannot return mail or children from the
successor S or close the handover.

1. Pause handover requests and all competing start, resume, restart and
   restore writers on both hosts. Keep automatic recovery disabled.
   Reconcile outstanding effects and reservations. Maintain exclusive
   control through recovery and prevent any launch of S while P is active.
   Only the operator enforces this last condition. There is no native
   block on manual successor resume. If you cannot exclude competing
   launches, stop here.
2. Run `agent-session list --format json` on each owning host. Match both
   full IDs and creation times against the handover. Check the owning
   daemon's latest audited failure for S. Require record readback and
   native proof that the failed launch Y and its processes stopped or
   that Y never launched. Confirm termination recovery cleared any marker.
   For `failed-record-only` verify the unchanged broker and absence of
   carry. Otherwise require Y's broker revocation. Use the listed
   incarnation as SI. After restoration this is the previous record.
   Checking it alone cannot prove Y stopped. Stop on a pending step,
   gap or changed identity.
3. On S's host, independently check the listed incarnation with the
   existing operator transfer **preview**. Use the full ID and incarnation
   of the distinct live coordinator C under the same owner. Add
   `--to-machine CM` only for a remote C.

   ```sh
   agent-session message transfer --from S --from-incarnation SI \
     --to C --to-incarnation CI --format json
   ```

   Require success for the exact source and `applied: false`. The preview
   runs the native stopped verifier under lock. Never add `--apply`.
   The lock ends when the command returns, so keep the writers paused.
4. On P's host use its listed `session_incarnation` as PI. Run the first
   command only for stopped P. If P is already running, skip to the
   broker check. Stop on unknown status.

   ```sh
   agent-session resume P --expected-incarnation PI --format json
   agent-session broker status --session P --format json
   ```

   Recheck both records. Require S still stopped and P running with
   the expected creation time and a matching ready broker, available
   capability and fresh heartbeat. Only then direct new work to P.
   On refusal or a lost response, inspect both sessions before retrying.
   Repair failed P launches under the [resume rules](../specs/domain-handover-v1.md#endpoint-resumes).
   Never start a substitute, delete either record or release a fence by hand.

Automatic recovery remains off on both sessions while the handover is
open. After a reboot or quota stop, repeat these checks and resume P
manually once its launch prerequisites are met. Keep S stopped throughout.

## Delete a session

Use `agent-session delete <ID> --request-id close:17` to supply an operation
key. Use the equals form for keys beginning with a hyphen, for example
`--request-id=--close`. The equivalent [HTTP DELETE](../specs/serve-history-v1.md) accepts the
same value as `request_id` in JSON. Use one key per target and set of options.
The key is optional with enforcement off. In that mode validation does not
enable replay protection or contact an authority.

By default, `delete` removes provider runtime files and session metadata only after bounded
checks verify the recorded runtime is stopped.

Before killing a live runtime, it:

1. inspects only the managed `0.0` pane;
2. captures its immutable tmux session/pane ids and process boundary;
3. validates the runtime's `AGENT_SESSION_*` ownership markers;
4. persists that identity for retry;
5. uses one tmux-server conditional command to kill only if the captured
   session, pane, and pane PID still match.

If the managed pane is replaced, it durably retains every unresolved observed
process identity before proceeding. It then targets only the captured tmux
session id.

On Linux:

- It snapshots each verified process-session member by PID and start time and
  requires the pane to be in a leaf cgroup-v2 `tmux-spawn-*.scope`.
- It pins the process sets observed before and during a bounded stabilization
  window after freezing that cgroup, revalidates the pane membership and cgroup
  inode, conditionally kills the exact tmux identity, and invokes `cgroup.kill`
  while the boundary remains frozen.
- The pane cgroup pins cover detached descendants and later cgroup migration.
  A helper pinned only through the process session must still belong to that
  session when signalled.
- The cgroup identity also records the Linux boot id, so startup recovery never
  applies an old PID/start-time or cgroup identity to a different boot.
- A durable ownership marker lets a delete retry or a restarted server thaw only
  a scope that deletion changed from unfrozen to frozen; a scope that was
  already frozen remains frozen.
- Without that distinct leaf cgroup, Linux deletion fails closed before
  mutating tmux.

Other Unix platforms retain verify-only handling for the pane process-group
boundary.

Cleanup and retry rules:

- Cleanup requires tmux and every retained process boundary to be gone.
- A retry can finish cleanup without another kill only when all persisted
  identities verify stopped.
- Live records created by an older version can be upgraded from their ownership
  markers.
- A stopped pre-upgrade record without a provable launch identity remains
  retained and returns `runtime-identity-unavailable`, `retryable: false`, and
  `action: manual-runtime-verification-required`; an operator must verify its
  runtime manually before removing that state.
- Plain deletion of a session with a live process-session member outside the
  pane's recorded cgroup returns
  `runtime-identity-mismatch`, `check: process-session-member-cgroup`, and
  `retryable: false`. The refusal names the outside PID, command and cgroup,
  even when the process lacks the runtime markers used for the process list.
  This can happen when a wrapper starts a helper in a separate user scope.
  Deletion refuses before signaling and retains the session metadata.
  Inspect the process tree and cgroup membership, then deliberately stop or
  relocate those processes, or use the explicit `delete --leave-processes`
  recovery below to remove only the verified tmux session and retain processes.
  Repeating ordinary close alone does not resolve the mismatched boundary.
- An owner who has decided to terminate the entire recorded runtime may use
  `agent-session delete <id> --recover-split-cgroup`. This explicit Linux path
  requires a complete, stable process-session snapshot, checks each captured
  PID and start time, pins each target with a pidfd, and rechecks the captured
  membership before signaling. It retains session state if any identity,
  membership, tmux postcondition, or process-stop check is missing or changes.
  Ordinary delete keeps the stricter pane-cgroup fence; this option does not
  move processes or signal a process group.
- Kill failures, ambiguous tmux errors, ownership mismatches, and surviving
  processes retain all session state.
- When tmux returns a successful but blank identity probe for a stale session,
  deletion confirms the exact session is absent and still requires every
  persisted process boundary to verify stopped before removing metadata.

Human success output reports the verified stopped state; the v1 JSON
`killed: true` field remains stable for ordinary successful deletion.
Its `termination_scope: "recorded-boundaries"` describes the verified recorded
runtime boundary; it does not certify that no escaped process exists.

On Linux, when the launcher finds `sccache` on PATH, it warms the cache before
starting the pane. Plain Cargo builds in any repository can reuse the same
socket as the CI warm-up (`/tmp/nils-cli-sccache-$UID/server.sock` by default).
The launcher honors `SCCACHE_SERVER_UDS` and pins the endpoint in tmux.
A cold start uses an allowlisted environment and a transient user service,
or runs directly from the launcher on hosts without a user manager.
If warm-up fails, the launcher disables Cargo's default wrapper for the pane
unless another wrapper is explicitly selected in `RUSTC_WRAPPER`.
Delete does not stop the cache or disconnect its clients.

After upgrading, restart the session launcher and relaunch existing panes to
apply the new environment. A clean shared server needs no restart. An older
server keeps its original scope and environment until it exits. Let clients
finish before retiring such a server and retrying deletion.

Observed processes carrying both runtime markers block ordinary deletion and
retain the session record, with narrow shared-daemon exemptions. Linux recognizes a shared `sccache`
server with executable basename `sccache`, parent PID 1, the server marker
`SCCACHE_START_SERVER=1` and no work arguments. The executable is checked through `/proc`,
not the process display name. Missing inspection data does not grant an exemption.
Attached cache processes, compiler wrappers, and unproven survivors still block.
Recorded process-boundary verification remains required before this exemption is
considered; a daemon still inside that boundary does not bypass termination.

Retained servers are reported as `shared-daemon-retained: <pid> sccache` in text
and in the optional `process_inventory.retained_shared_daemons` array in JSON:

```json
{
  "retained_shared_daemons": [
    { "pid": 12345, "command": "sccache", "reason": "shared-daemon-retained" }
  ]
}
```

Linux also recognizes Codex 0.162.1 provider-managed app-server and updater
processes. Deletion must run with the owning `CODEX_HOME` (or default Codex
home). The proof binds that independently selected home, the current provider
package executable, the daemon command, and the provider PID record's boot ID
and native process start time. A candidate process's environment or display
name cannot choose its own exemption. The inventory names retained processes
`codex-app-server` and `codex-daemon-updater`.

These provider daemons are shared per provider home and excluded from session
marker and recorded cgroup liveness checks. A cgroup containing proven shared
infrastructure is not frozen or killed: deletion terminates the verified tmux
target and still refuses if other session processes survive. An interrupted
whole-cgroup termination is retained for inspection if replay would target a
proven shared provider daemon. Session-private app-servers with private listen
sockets remain ordinary session work.

The same inventory field reports retained servers when another survivor blocks
deletion. Retaining a shared daemon never grants signaling authority over it.

Every deletion success, including `--leave-processes`, includes
`data.process_inventory`. A `session-termination-failed` refusal on delete
reports the same snapshot under `error.details.process_inventory`, even if
the marker scan found no blockers. For example, a successful close can report

```json
{
  "termination_scope": "recorded-boundaries",
  "process_inventory": {
    "complete": false,
    "inspected_processes": 12,
    "uninspected_processes": 1,
    "reasons": { "permission-denied": 1 },
    "skipped_processes": [
      { "pid": 41, "reason": "permission-denied", "membership": "outside" }
    ],
    "boundary": {
      "populated": false,
      "member_pids": [],
      "members_complete": true,
      "populated_without_visible_members": false
    }
  }
}
```

Each skipped PID keeps the marker scan incomplete. Scan-wide failures such
as a time limit contribute a reason without a PID. Text retains the counts and
warns that additional processes may remain unless every skip is verified
outside, every recorded scope is empty and no scan-wide failure occurred.
An outside process may have left the scope. Membership describes only the
snapshot, and is `unknown` without trustworthy cgroup and process identity
evidence, including on macOS.

For example, a refusal can include this `boundary` even with a complete marker scan

```json
{
  "populated": true,
  "member_pids": [],
  "members_complete": false,
  "populated_without_visible_members": true
}
```

On Linux, `populated` is true if any verified current or retained scope
reports population, false only for verified empty scopes, and `null` when
unknown. The sorted `member_pids` include visible descendants and shared
daemons. A partial walk keeps readable PIDs and sets `members_complete` to
false. A populated scope with no visible members sets
`populated_without_visible_members` even if other scopes expose PIDs.
Check the original process namespace before retrying. This diagnostic
snapshot does not change the earlier stop verdict or authorize signaling.

### Recovery evidence for guarded Codex deletion

For interactive Codex sessions, `--if-stopped` and `--if-idle` report
`recovery.status` in the JSON result. A value of `published` means the
private store recorded verified stop evidence for the original account and
one exact local rollout. Ordinary `delete` and `--leave-processes` never
issue this evidence. Deleting a newer source cannot revive an older receipt.

Before deletion, record the provider conversation UUID. On the same host,
use the same private state directory and boot, within 24 hours of deletion.
Run the check first. If it succeeds, start a new managed session.

```bash
agent-session start --agent codex --resume PROVIDER_SESSION_ID --check-resume --format json
agent-session start --agent codex --resume PROVIDER_SESSION_ID --format json
```

The local CLI recovers the original working directory and applied account.
An explicit `--account` must match, and the broker must still list it. Keep
the original provider root and rollout in place. Changed or duplicate history,
an incomplete scan, uncertain process exit or missing authority blocks recovery.
An explicit account cannot replace missing evidence. Console and cross-host
moves cannot use this receipt.

The check neither consumes nor reserves evidence. Start rechecks it and
spends it before creating the replacement. A failure or lost response after
that point can leave no reusable receipt. Inspect `agent-session list` and
the replacement's status before taking any further action. Do not retry
automatically or copy receipt files to recover a launch.

- An ineligible source can still be deleted. The result reports
  `unavailable` and a `recovery.reason`, such as `binding-unavailable`,
  `account-transition` or `history-unavailable`.
- A resume move can exclude recovery without blocking guarded deletion.
  An active source fence reports `move-source-fenced` and an incoming
  reservation reports `move-destination-reserved`. Neither issues evidence.
  A lock timeout or unreadable move ledger still refuses deletion.
- If evidence cannot be saved, `delete-recovery-stage-failed` retains the
  record. The runtime has stopped, including after idle teardown. Correct
  the storage problem and retry with `--if-stopped`, the same incarnation
  and any unread guard used on the original request.
- Once the session directory has been renamed, deletion is committed.
  A publication failure reports `deleted: true` and `recovery.reason` of
  `publication-failed`. An interruption here can also leave a deleted
  source without usable evidence.

### Delete only an already-stopped session

Use `--if-stopped` when a caller must remove session state without asking
`agent-session` to stop the runtime. The caller must provide the expected
runtime incarnation:

```bash
agent-session delete <id> --if-stopped --expected-incarnation <incarnation> --format json
```

This option is mutually exclusive with `--if-idle` and `--leave-processes`. It removes the
record only after rechecking the incarnation under the lifecycle lock and
positively verifying that tmux and the recorded process boundaries are stopped,
with no associated processes remaining. It never signals the runtime. Success
reports `killed: false` and `termination_scope: "none"`.

The operation fails closed with `session-incarnation-conflict` if the record
has changed, `session-state-mismatch` if it is running or still has associated
processes, and `session-status-unknown` if stopped state cannot be proved. If
`session-termination-in-progress` is returned, a durable interrupted
termination still owns recovery (including any thaw obligation); retry with
ordinary `delete` to complete that recovery before removing the record.

To also preserve pending unread mail, add the opt-in predicate:

```bash
agent-session delete <id> --if-stopped --expected-incarnation <incarnation> --if-unread-empty --format json
```

The unread predicate is checked against the locked message store while the
recipient lifecycle lock remains held through removal. Local and remote message
admission use the same lifecycle fence, so a message delivered after an earlier
list snapshot either prevents deletion or is refused after removal. A second
list read is unnecessary. The predicate counts stored unread messages for the
session across incarnations; read or acknowledged messages do not block it.
A missing registry represents an empty store.

When a successor continues the work, first move the unread mail with
[`message transfer`](../specs/coordination-mailbox-v1.md#transfer-from-a-stopped-session),
then run the guarded delete. Transferred messages do not block it. A successor on
another machine needs `--to-machine`: the first run only queues, so repeat it
until `complete` is true.

An unread message returns
`session-mailbox-not-empty` with `details.predicate: "unread-empty"` and
`details.unread_message_count`. An unread state that cannot be verified (such as
an unreadable, corrupt, or locked store) returns `session-mailbox-unknown` with
the same predicate. Refusals also expose typed `retryable`, `next_action`, and
`recovery` fields without message content or private paths. Both refusals retain
the session and unread mail.

Existing runtime, incarnation, and child guards still apply. Omitting this flag preserves
ordinary delete and stopped-only behavior.

### Retire a running idle session

Use `--if-idle` for a running managed Claude, Codex or agy session. Supply the exact
runtime incarnation. Add `--if-unread-empty` when unread mail should preserve the session.

```bash
agent-session delete <id> --if-idle --expected-incarnation <incarnation> --if-unread-empty --format json
```

The owner rechecks the incarnation, running state, and runtime-bound provider
activity. It requires no pending provider ingress and, for Claude and Codex,
an observably empty composer. The lifecycle lock serializes resume, managed input, and mailbox
delivery. The locks stay held through ownership-checked teardown and removal.

- Claude requires settled hook activity for the bound conversation with no
  open tool call or pending attention. Retirement captures the composer,
  rechecks native idleness with `claude agents --json`, then captures the
  composer again to catch a draft that rendered late. It then requires that
  no tmux client is attached, because only an attached client can type, and
  refuses with `session-client-attached` otherwise. The client check runs
  after the final capture and again immediately before teardown. It never
  changes tmux pane state, and `send` stays serialized behind the same
  lifecycle lock. The contract is best effort, fenced against attached clients
  and serialized injected input. The residual is a client that attaches and
  types within the last interval between the final client check and teardown.
- Codex verifies the live primary thread. The proxy fences native provider
  requests such as turn starts, reviews, shell commands, and compaction.
  Read-only inspection requests can pass through. On Linux, once these checks
  pass, `--if-idle` automatically uses the [split-scope recovery checks](#terminate-a-verified-split-scope-runtime-explicitly).
  An MCP server in another user scope can be stopped if it still belongs to
  the pane's verified process session. Sharing that extra scope alone never
  selects a process for termination. The deleting command must run outside
  the target process session.
- agy requires recorded activity of the bound conversation in `waiting`. The
  bridge then holds its idle state until teardown, so no prompt, mail wake or
  clear can start. The hold is checked again immediately before teardown.
  The pane is read-only and has no composer. The session record is removed
  only after the bridge, the agy process and every process below it have
  ended; otherwise deletion fails with `session-termination-failed` after the
  runtime was stopped. The workspace may already be gone. A session that has
  not completed a turn or a clear is still `starting` and is refused as
  `session-status-unknown`.

Success returns the ordinary delete receipt with `deleted: true` and
`killed: true`.

Predicate refusals return nonzero with a JSON error and retain the runtime and
session record.

| Error code | Reason |
| --- | --- |
| `session-incarnation-conflict` | The exact runtime incarnation changed. |
| `session-state-mismatch` | The session is stopped or has active or pending provider work. `details.state` names the failed predicate: `stopped`, `working`, `provider-event-pending`, `completion-evidence-pending` (a Claude Stop without a native idle observation after it), `provider-tool-pending`, `permission-prompt` or `needs-input`. A Claude Stop whose idle proof was observed is settled even before the next hook event rewrites the activity file. `clear --wait-idle` waits on `working`, `provider-event-pending`, `completion-evidence-pending` and `provider-tool-pending`, and refuses at once on `stopped`, `permission-prompt` and `needs-input`. |
| `session-status-unknown` | Running status, the provider fence, or idle state could not be verified. |
| `send-composer-not-empty` | The composer contains a draft. |
| `send-composer-unobservable` | An empty composer could not be verified. |
| `session-mailbox-not-empty` | The optional unread predicate found unread mail. |
| `session-mailbox-unknown` | The optional unread predicate could not verify the mailbox. |
| `session-idle-delete-unsupported` | The runtime is not a managed Claude terminal, a live Codex proxy with retirement support or an agy bridge with `agy_retire_v1`. The message names the requirement for the session's provider. |

Unmanaged runtimes, older Codex proxies and older agy bridges return
`session-idle-delete-unsupported` when running. Stop and resume such an agy
session once to get a bridge that supports it. The child, process-ownership and interrupted-termination checks
also apply. `--if-idle` and `--if-stopped` are mutually exclusive.

### Leave processes running explicitly

A daemon can escape the pane tree or move out of its Linux cgroup while retaining
`AGENT_SESSION_ID` and `AGENT_SESSION_RUNTIME_ID`. A failed ordinary delete now
includes `blocking_processes` entries with `pid`, `command` (executable name
only), `start_time`, `boundary`, `cgroup`, and `observed_at`. On Linux, the
start time is the verified process start time in kernel ticks, `boundary` is
`session-marker/runtime-marker` when both markers match, `cgroup` is the
process's own cgroup v2 path, and `observed_at` is Unix time in seconds.
Unavailable values are `null` in JSON and `unknown` in the refusal text. On
macOS, start time, cgroup and observation time are currently unavailable in
this inventory. Boundary-verification failures report `retryable: false` when associated
live processes are observed, with an explicit recovery action.
Stop or relocate those processes deliberately, or acknowledge leaving them behind:

```bash
agent-session delete <id> --leave-processes --format json
```

This CLI-only recovery path checks ownership, conditionally kills the exact tmux
session, verifies its absence, revokes coordination capabilities, and removes
session state. It deliberately does not signal process groups, the provider,
broker processes, or escaped daemons directly. Processes that survive tmux shutdown
remain running, lose normal session management, and appear in `survivors`.
The response reports `termination_scope: "tmux-only"` and `killed: false`;
it does not claim that the provider or every session-launched process stopped.
Text output gives the same warning and names the observed survivors.

The process inventory is a bounded snapshot of same-user processes carrying both
exact runtime markers, on Linux and macOS. Arguments and environment values are
never printed. `survivor_scan_complete: false` (or `process_scan_complete: false`
in errors) means permissions, process churn, the time budget, or the 128-entry
limit prevented a complete inventory. Processes that removed their markers may
remain unlisted. Inspect survivors before taking any further action.
The same inventory counts and reasons accompany this explicit recovery result.

### Terminate a verified split-scope runtime explicitly

Use this only when the owner has selected termination of the complete recorded
runtime after ordinary deletion refused the split cgroup boundary:

```bash
agent-session delete <id> --recover-split-cgroup --format json
```

This Linux-only path and verified Codex idle deletion keep outside helpers
separate from the pane's cgroup evidence. Each helper is pinned by PID and
start time. After writing the pause journal, deletion checks the start time
and process session again immediately before SIGSTOP. It arms automatic
resume only after sending the stop. SIGCONT and SIGKILL also require a fresh
match. Retry and interrupted teardown check the retained identities before
acting, including a helper recorded in both member lists.

A changed or incomplete snapshot blocks termination and keeps the record for
inspection. With a stable snapshot, deletion verifies that the tmux session,
process session and recorded cgroup have stopped before removing state.
The kernel does not combine a session check with signalling a pidfd. If a
helper changes sessions between those operations, it can still receive the
signal. A later mismatch blocks further signals to that helper, so a stopped
helper may require manual recovery.

This option does not relocate processes or signal a process group. It is
mutually exclusive with `--if-idle`, `--if-stopped` and `--leave-processes`.
Reason classes include `permission-denied`, `process-read-failed`,
`argv-only-or-sip-redacted`, `process-changed`, `time-budget-exhausted`, and
`entry-limit-reached`, and `process-list-output-limit`. Counts cover observed
inspection attempts; a time, output or entry
limit can leave an unknown number of additional processes uninspected.

On macOS process enumeration has a separate 1 MiB output bound; exceeding it
reports incomplete inventory instead of silently accepting a process-list prefix.
The scanner uses the kernel's argument-size limit. System Integrity
Protection can omit a protected process's environment even when its arguments
were readable; an absent environment is reported as uninspected rather than
proof that the process has no runtime markers. No elevated privileges or SIP
changes are required. Ordinary deletion still verifies its recorded boundary;
the extra inventory cannot prove complete termination outside that boundary.

`--leave-processes` preserves the existing child-session guard; use
`--orphan-children` separately when deliberately orphaning managed child sessions.
Ownership mismatches and ambiguous tmux probes still retain the record. An
interrupted frozen/kill transaction must be recovered through ordinary deletion
before this flag can be used. Retired external runtimes remain unsupported.

## Startup failures

A fresh `start` or HTTP create that observes the provider stop before readiness
returns `start-failed` (CLI exit 1). Inspect `error.details.reason`,
`provider_exit_code`, and the optional redacted `stderr_tail` for the cause.
The retained `session_id` makes the failed attempt addressable. Retry with a
fresh session ID only when `retryable` is true; uncertain cleanup requires
inspection first.

`startup-trust-required` identifies a folder or repository trust screen.
Review the requested working directory and configure its provider trust entry
before retrying.
`startup-prompt-required` identifies a recognized sign-in or setup screen.
The launcher does not accept these prompts automatically and attempts verified
cleanup so the failed create does not leave a silent live orphan.
An unobservable or still-starting runtime is not proof of failure; reconcile
that attempt before creating another session.

## Claude native messages

With Claude Code 2.1.224 or later, managed sessions default to
`crossSessionInbound: "refuse"` when no settings file is supplied. With
`refuse`, other Claude sessions cannot send native
messages or idle notices to them. A sender can see an initial success result
before the refusal notice arrives. Use the coordination mailbox for messages
that need a receipt. The launcher does not deny `SendMessage`, which Claude
also uses for subagents and teammates. Unmanaged sessions are unchanged.

To allow inbound messages for one session, add these arguments to its start
command. This opts into accepting messages that bypass the mailbox.

```bash
--agent-arg=--settings --agent-arg='{"crossSessionInbound":"accept"}'
```

With repeated `--settings` options, Claude Code 2.1.354 uses only the last
source. The launcher adds `refuse` to inline JSON if the key is missing.
An explicit `accept`, `hold` (queue messages until accepted) or `refuse`
takes precedence over the default. [Claude Code inbound controls](https://code.claude.com/docs/en/cross-session-messaging#control-inbound-messages)
can still enforce stricter project or local settings.

A settings file must specify `crossSessionInbound` itself. The launcher passes
the original path unchanged because Claude resolves [permission rules such
as `Read(/private/**)`](https://code.claude.com/docs/en/permissions) from the
file's directory. Relative paths resolve from the session working directory.
Keep the file available and unchanged during launch. After an upgrade, an
existing session keeps running. If its file lacks the key, add it before
restart or resume. Restart, account switching and automatic authentication
recovery check the file before cancelling auto-resume or stopping the session.
A blocked account switch reports `invalid-claude-settings`. The launcher checks
the file again on relaunch. Clear keeps the running process.

Claude can ignore an entire invalid settings source in print mode. For
`run` with caller settings, the launcher checks the effective source with
the selected provider's [`doctor` command](https://code.claude.com/docs/en/cli-reference)
before starting the prompt, even for an explicit `refuse`. Invalid settings
or an unrecognized diagnostic report stop the run. This check requires a
compatible doctor report (verified with Claude Code 2.1.354). Keep secrets
out of settings.

## Local Claude settings

A profile-free interactive Claude start with a custom `ANTHROPIC_BASE_URL`
uses `<state-dir>/local-claude/<uuid>` as its own `CLAUDE_CONFIG_DIR`.
Each start gets a new directory with mode `0700`. Its `settings.json` has
mode `0600` and starts with only the managed hooks from the configured
`agent-hook` policy, or an empty object when no policy is installed.
The launcher preserves caller settings, hooks, model and effort when
applying the [native message default](#claude-native-messages). It copies no credentials or settings from a login.

The private directory also links `CLAUDE.md` and `rules/` from
`$HOME/.claude`, so the session gets the user's global instructions and later
edits reach it. Every start, resume and restart adds a missing link after the
directory passes validation. A missing source adds nothing. An existing entry
in the private directory is never replaced, and nothing else is linked or
copied from `$HOME/.claude`.

The private `.claude.json` starts with onboarding and the auto-mode notice
marked complete. The launcher copies a positive trust decision from
`$HOME/.claude.json` only for the canonical working directory or its verified
main Git repository. This covers subfolders and linked worktrees whose
registration in the main repository points back to that checkout. Trust in
an arbitrary parent directory or a `.git` file alone is insufficient. The
private state names only the working directory.

Missing, unreadable, malformed or linked state grants no trust. If Claude
asks “Trust this folder?” or “Trust this repository?”, startup returns
`startup-trust-required` and removes the pane. Review the folder or repository
in ordinary Claude Code and retry only after accepting trust there.

In-place resume and restart reuse this directory and the same conversation.
An endpoint supplied only through the environment is read again at launch.
Changing it does not move the conversation. A missing or unsafe directory,
settings file or state file stops the launch with `local-claude-config-unavailable`. Sessions started without
isolation continue running in their original location. Start a new session
to use a custom endpoint if the original record has no private directory.
The launcher does not move existing conversations or repair shared preferences.

Claude keeps conversation history under this directory. History discovers
new private directories on catalog refresh. History and archive scans keep
finding transcripts after session deletion while the private directory
remains. They skip linked, foreign-owned or non-private configuration
directories. History cannot restore the private launch settings, so it
marks these conversations read-only and refuses resume with
`history-resume-not-supported`. Use in-place resume while the session exists.

If a shared and a private Claude transcript have the same provider UUID,
History hides the ambiguous ID and refuses reads, change watches and resume.
An open private watch stops if the parent or session directory is no longer
an owned, private directory.

Session deletion and temporary-directory cleanup leave the directory in
place. Remove it manually only after retiring the session and deciding its
history is no longer needed.

## Per-session temporary directory

Every managed tmux session launches with its own mode-0700
`${AGENT_HOME}/tmp/<short-id>` directory as `TMPDIR`. The name is eight characters
derived from the session ID. The value is the resolved path, so no component is a
symlink and guards that reject symlink ancestors accept it. The short name leaves
room for socket paths: an `AGENT_HOME` of at most 48 bytes, measured after
resolving symlinks, keeps browser sockets within the macOS and Linux limits.
This is the `tmp` class of the agent write-location contract in agent-runtime-kit
([`write-locations.md`](https://github.com/sympoies/agent-runtime-kit/blob/main/core/policies/write-locations.md)).
`AGENT_HOME` defaults to `${XDG_STATE_HOME:-$HOME/.local/state}/agent-runtime-kit`.
Only the new tmux session sees `TMPDIR`; `TMUX_TMPDIR`, the launching process and
launchd services are unchanged.

- The directory is created at start, resume and restart, and `agent-session` records
  an owner file in it. The owner file, not the directory name, identifies the session.
  A sweep only touches directories whose owner file names the same `--state-dir`.
- When the runtime exits, the grace period starts (default 24 hours, set with
  `AGENT_SESSION_TMP_GRACE_SECS`). Relaunching the session within the grace period
  keeps the contents; after it, the contents are removed before the relaunch.
- `agent-session tmp sweep [--grace-secs N] [--format json]` removes directories of
  provably stopped sessions past the grace period and aged orphans with an absent
  record in the same state root. Foreign state roots are always preserved, even
  when the foreign root no longer exists. Unreadable records, uncertain liveness,
  locked sessions and untrusted filesystem ownership prevent reclamation.
  The session lock remains held through reclamation.
- Sweep and relaunch unlink owned symlinks (including dangling links) and Unix
  sockets inside an expired directory without opening them or following links.
  The temporary root and session directory must be real directories. A foreign
  owner anywhere in the tree, a FIFO, a device or another unsupported file type
  keeps the whole tree. Group or other write access also prevents reclamation
  except on symlinks, which always report mode 0777 on Linux.
- Mounted subtrees, including same-device bind mounts, are retained. Both the
  preflight and deletion walk verify mount identity. Missing mount evidence
  prevents reclamation. Linux requires `STATX_MNT_ID` (Linux 5.8 or newer).
- On macOS in the current boot, the sweep requires a stopped, revoked broker
  that matches the persisted runtime's boot UUID, launch ID, generation and tmux
  identity. The managed name and captured tmux target must be absent. The pane
  must be gone, and a bounded process-table scan bracketed by process-group
  probes must confirm an empty group. Any retained prior runtime boundaries
  also require proof of absence. A held heartbeat lock counts as live. A
  remaining heartbeat must be readable and belong to the same incarnation
  before revocation. Missing or conflicting terminal proof retains the paths
  with `unknown`. The sweep keeps the session record in either case.
- Every `serve` role runs a complete sweep after binding its listener and then
  hourly, using its configured tmux executable. This does not depend on the board,
  a relay connection or session launches. Passes do not overlap. A CLI-only host
  without `serve` must schedule `agent-session tmp sweep` itself; every launch also
  retains its best-effort two-second sweep.
- Sweep JSON contains `grace_secs`, a `removed` count and `retained` counts by fixed
  reason; text and daemon diagnostics contain counts only. Roots, session IDs,
  filenames and filesystem error values are never included in sweep reporting.
- To keep the system `TMPDIR` for one session, start it with
  `--env AGENT_RUNTIME_SESSION_TMPDIR=system` (a public launch switch, see below).

## Read logs

For a stopped session without a one-shot run log, `agent-session logs <id>`
reads the private startup diagnostic first. If that file is absent and the
provider exited with a non-zero status, logs show the status followed by up
to 4096 bytes of redacted stderr when available. This also covers a Claude
pane that disappears after creation succeeds. Inspect logs before resuming,
since a new launch clears the previous diagnostic files.

## Retained DSH session records

`agent-session` no longer starts DSH sessions. Existing session records remain
readable, but resume returns an actionable unsupported-profile error without
changing the record or starting a tmux session. Remove DSH launch profiles from
the serve configuration before starting the daemon.

## Switch provider accounts

With `AGENT_SESSION_CLAUDE_ACCOUNT_BROKER` configured, each daemon-created
Claude session binds to a chosen account: the broker materializes a
per-account `CLAUDE_CONFIG_DIR`, the binding survives resume, and a switch
relaunches the session with `--resume` in the new account directory. See the
[Claude account broker](../specs/serve-api-v1.md#claude-account-broker).

`account switch <id> --account <nickname>` is the local, owner-run CLI for the
same switch as serve's `PUT /sessions/{id}/account`; both call one shared code
path and need no serve token.

- Claude preflights the next account, stops the session and resumes the same
  conversation under that account. A busy session queues the switch unless
  authentication quarantine blocks input. In that case a different-account
  switch can proceed without waiting for the turn to become idle. The receipt
  reports `admission_reason` as `auth_quarantine` when this exception applies.
- Run from inside the session's own tmux session, a Claude switch only queues.
- Codex binds the account for the next prompt: the CLI durably queues it and
  the serve daemon's control connection applies it at the idle boundary, so the
  next prompt is fenced until then. A Codex switch needs a running serve daemon
  to apply; re-selecting the current account cancels a queued switch. A
  binding shown as `failed` after a serve restart is repaired the same way,
  including by re-selecting its own account.
- `--expected-incarnation` fences the switch to one runtime and defaults to the
  current one.
- JSON output returns the provider's `codex_account` or `claude_account` view
  with `session_incarnation`.
- Failures keep serve's typed codes (`claude-account-switch-refused`,
  `<provider>-account-session-incarnation-conflict`,
  `<provider>-account-unknown`, `<provider>-account-unsupported`).

`account show <id>` returns the current account and any queued `next` one, plus
`nickname` and `pending_nickname` (null when absent) for codex, claude and agy
alike, so a live-session retirement check reads one shape. An agy session
reports the nickname it was launched under and never a pending one. Both
commands, and `resume`, use the provider's account broker variable from the
caller's environment, or else the brokers serve recorded in the private state
dir at startup; with neither, `show` reports the account as unsupported.

After stopping, a Claude switch retires the stopped runtime's coordination
incarnation before resuming. If the resume still fails, it returns
`claude-account-switch-resume-failed` with the `agent-session resume <id>`
recovery command; the session is stopped with the account queued.

On macOS, a revoked broker from the same boot may be retired or replaced only
when all of these hold:

- its persisted identity exactly matches the prior record;
- both the managed tmux name and numeric target were absent before launch;
- a complete process-group probe is empty.

The group is checked again under the coordination lock before replacement.
Live, unavailable, or mismatched evidence still refuses recovery.

## Model and effort settings

Session creation retains `model_settings` in the session record, scoped to the
runtime launch ID. `list --format json`, HTTP session responses, and board
records expose nullable `model` and `reasoning_effort` fields. Missing values
are unknown, including old records without explicit launch settings; consumers
must not infer values from accounts, profiles, or the title-generation model.

The launch projection recognizes Claude `--model` / `--effort` and Codex
`-m` / `--model`, `-c` / `--config` model and `model_reasoning_effort`
overrides, including local Codex `--oss` models. A local Claude-compatible
launcher can supply the same explicit flags. Provider config files,
wrapper-internal settings, and implicit defaults are unknown until the provider
reports them.

Matching provider hooks can update bounded model/effort metadata:

- Claude `SessionStart` model and structured `effort.level` metadata are
  projected by `agent-hook` activity rules without forwarding prompts, paths,
  or raw provider identities.
- Matching tool/stop hooks update effort and read at most 64 KiB from the
  trusted primary transcript for the actual model. A model switch becomes
  visible after the provider emits that evidence.
- Both helpers must be updated; older helpers safely leave unavailable fields
  unknown.

Managed Codex app-server thread responses report resolved defaults, and
successful `turn/start` responses confirm later explicit model/effort changes.
Observations must match the active runtime and provider session; auxiliary
sessions cannot replace primary settings. A changed model without an effort
observation clears the previous effort. Labels resembling credentials or paths
are omitted.

To change effort on an existing Claude session, use `/effort` in that session.
After a matching provider hook reports the change, confirm `reasoning_effort`
with `agent-session command SESSION_ID --format json`. Claude transcripts omit
effort, so `refresh` alone cannot recover an unreported change.

Restart, resume and account switches that relaunch the provider reuse the
observed effort and model choices for the bound conversation. The first
resolved model leaves a launch alias such as `opus` free to resolve again.
An explicit switch or a later change from that observed model updates the
next launch. Settings without a usable observation keep their launch arguments.

## Public launch switches

`agent-session start --env AGENT_RUNTIME_SUPPRESS_MEMORY=1` passes a switch to
both the provider process and its startup hooks. Repeat `--env KEY=VALUE` for
multiple switches. This is a public, non-secret surface: keys and values are
persisted as `launch_env` and returned by JSON start/list/board responses.
Never pass credentials or private values.

The default allowlist contains `AGENT_RUNTIME_PROJECT_CONTEXT_FILE`,
`AGENT_RUNTIME_PROJECT_READBACK_PATHS`, `AGENT_RUNTIME_SUPPRESS_MEMORY`,
`AGENT_RUNTIME_SUPPRESS_HEALTH`, `AGENT_RUNTIME_SUPPRESS_PREFLIGHT`,
`AGENT_RUNTIME_SUPPRESS_FINISH_GATE`, `AGENT_RUNTIME_SESSION_TMPDIR`,
`AGENT_RUNTIME_TEST_FIRST_EVIDENCE_DIR`, `FORGE_IDENTITY_PRINCIPAL`, and
`AGENT_SESSION_AGY_MODEL`. Configure
`AGENT_SESSION_LAUNCH_ENV_ALLOWLIST` as a JSON array to replace that list;
`[]` disables overrides. Configured keys must be uppercase `AGENT_RUNTIME_`
switch names without credential words or one of the two named exceptions above.
At most 16 unique assignments are
accepted, with values bounded to 1024 bytes and no control characters.
Values are literal; empty values and `=` within values are preserved.

The Console start path forwards `launch_env` to the target daemon and requires
an exact echo. A relay that strips the field produces `launch-env-unconfirmed`
after creation; inspect the created session before retrying. Configure the
same allowlist on the caller and target daemon for custom switches. Resume,
account switching, clear/rebind, and runtime recreation retain the saved map;
a recreated provider receives the same overrides. Recreation revalidates the
current allowlist and refuses a saved key that is no longer approved.

Use `start --agent agy --account NAME` locally or with `--via-console`. Install
the access-only home on the destination before starting. The destination checks
[account and usage admission](../specs/serve-session-create-v1.md#session-creation).

For a fresh agy start, use `--model ID` locally or with `--via-console`, with or without
`--account`. It overrides the caller's `AGENT_SESSION_AGY_MODEL`. Combining it with
`--env AGENT_SESSION_AGY_MODEL=ID` returns `launch-env-key-duplicate`. Console forwards
the effective switch. The destination verifies the listed model and its ACP confirmation.

An exact-ID agy resume refuses `--model`. With no `--env AGENT_SESSION_AGY_MODEL=ID`
it keeps the model the most recent of its sources ran under, taken from the source
record or its history archive; sources that recorded no model are ignored, and a
difference between sources is not a refusal. A source model the host listing no
longer carries refuses the resume with `agy-model-unavailable` and creates no
session. A conversation no source recorded a model for launches on the provider
default and reports `model_source: "unknown"`. An archive written later for an
older record keeps the newest verified model and its source timestamp, so the
shared history file does not revert the choice.

The daemon pins `PATH`, `CODEX_AUTH_PROFILE_NAMES`, `AGENT_SESSION_BIN`, and
`AGENT_RUNTIME_TRUSTED_CLI_ROOT` into each new or resumed pane so a long-lived
tmux server cannot supply stale values. An unset roster or trust root is pinned
as an empty value. An already-running pane keeps the environment it inherited when it was created; stop and resume that
managed session (or create a new one) to refresh it.

### Turning off agy self-update

agy replaces its own executable in the background, so a managed session can
lose the binary it is running. Set `AGY_CLI_DISABLE_AUTO_UPDATE=true` in the
environment `agent-session` runs in, such as its service unit or the shell that
starts it. Every agy process agent-session then starts carries it, the launcher
probes and the ACP provider alike, and no other inherited variable does.

Set it where the daemon runs, not on the tmux server. The daemon pins the
switch into each new pane from its own environment, so a value the tmux server
holds is replaced, and cleared when the daemon has none.

This is read from the environment, not a launch switch: it is not persisted as
`launch_env` and `--env` refuses it. agent-session forwards the value verbatim
and supplies no default; `true` is the value agy acts on. A pane keeps the
environment it was created with, so a session started before the setting stops
and starts again to pick it up.

## Keep secrets out of commands

- Prompts are stored under the local agent-session state directory and are not
  printed in command output.
- For sensitive prompts, prefer interactive `start`; one-shot `run` may need to
  pass the prompt through the underlying agent process command line depending
  on that agent's CLI capabilities.
- `send` routes literal text through a private (0600) buffer file loaded into
  tmux, so it never appears in the tmux command line or command output. The
  JSON contract reports only `sent_text` (a boolean) and the special-key names,
  never the text itself.
- For secrets, prefer `--text-stdin`: `--text <value>` still places the literal
  in agent-session's own process arguments (visible in `ps` to same-user
  processes), exactly as the existing `--prompt` flag does.
- Values passed with `--agent-arg` are persisted in the private session record
  so durable resume can recreate the same provider invocation. Do not put
  secrets in provider arguments.
- For managed Codex sessions, `start` and `run` accept only options and their
  values in `--agent-arg`. Supply each token separately, for example
  `--agent-arg=-m --agent-arg=example --agent-arg=-c --agent-arg=web_search=disabled`.
  You can repeat `-c`. The launcher preserves spelling and order. Only known
  value-taking options accept separate values. Supply an unknown option as a
  flag or use `--name=value`. A standalone `-` or `--` is refused.
  Use `agent-session start --resume <PROVIDER_SESSION_ID>` to resume a conversation.
  Start and resume preflight return `reserved-agent-arg` (exit 64) for invalid
  arguments. A stopped session with invalid stored arguments reports
  `resumable=false`. Resuming it returns `session-not-resumable` (exit 65)
  and leaves the stored arguments unchanged.
- For Claude sessions, provider identity/resume flags such as `--session-id`,
  `--resume`/`-r`, `--continue`/`-c`, `--fork-session`, and `--from-pr` are
  reserved for agent-session so the stored resume identity stays exact.

## Lifecycle enforcement

Keep enforcement off until every host has the released binary, all
consumers send operation keys, and the authority can handle all required
Start identifiers, including work without an issue. Verify the authority
against the shared vectors and measure its per-host p95 response time
before choosing the deadline. Rehearse rollback in isolated state first.

### Upgrade receivers and forwarders before senders

Keep enforcement disabled throughout the upgrade. Upgrade every destination
daemon first, then the Console relays and any other forwarding services.
Upgrade CLI, Console and service senders last. An older create receiver
ignores `request_id`, while older archive and maintenance receivers reject
the field. An older relay can drop the Start key and cause even an upgraded
destination to generate a different UUID.

Before activation, use isolated test state and a recording authority fixture
to check each route. Send a known UUIDv7 through direct Start and both
Console start paths. Compare the caller's key with the destination's
`request_id` and the authority's `items[].request_id` on every query.
Check parent change, delete, archive and destructive maintenance with
distinct keys. Replay each request after a restart and verify that no effect
runs twice. A successful response alone cannot establish key preservation.
Keep enforcement off if any hop drops, replaces or rejects a key.

### Prepare each host

Only the host operator should install these files. Use either
`/etc/agent-session` (physical `/private/etc/agent-session` on macOS) or
`.config/agent-session` under the effective user's OS account home.
Never install the same file in both locations. Files, the authority program
and their containing directories must belong to root or the effective user
and must not be writable by group or others. Use regular files, no symlinks,
and an absolute executable path. Neither the caller's environment nor the
session state directory selects configuration.

Install `lifecycle-policy.json` with enforcement disabled. Substitute the
host's trusted operator identity and choose the default for new sessions.
The operator creation time is in Unix seconds.

```json
{
  "enabled": false,
  "managed_by_default": false,
  "operator": {
    "machine": "example",
    "session_id": "operator",
    "created_at": 1767225600,
    "incarnation": "operator-1"
  }
}
```

Install `lifecycle-authority.json` with `command` set to the absolute
executable path and `timeout_seconds` between 1 and 10 (default 5).
The following checks are read-only and never execute the authority.

```sh
agent-session lifecycle-policy --check --format json
agent-session lifecycle-policy --check --check-authority --format json
```

Inspect `policy` even if the count of unclassified records makes the check
exit nonzero. `missing` means no policy is installed, `disabled` means an
explicit switch-off and `enabled` means enforcement is on. Unreadable,
ambiguous, unsafe or malformed policy blocks writes with `EvidenceNeeded`.
New sessions receive the configured marker even while disabled. Without
the policy they stay unclassified.

### Classify records and verify activation

Quiesce writers. Outside a session, prepare a private JSON array with one
entry per mutable record. Use each exact stored `id` and `created_at` and an
operator-reviewed boolean `managed`. Do not infer the choice from roles,
lineage or a session's environment. Run this sequence separately on every
host and state directory, with `MANIFEST` pointing to that file.

```sh
agent-session lifecycle-policy --check --manifest "$MANIFEST" --format json
agent-session lifecycle-policy --apply --manifest "$MANIFEST" --format json
agent-session lifecycle-policy --check --manifest "$MANIFEST" --check-authority --format json
```

Proceed to apply only when the first check reports the expected missing
classifications. Investigate conflicts, stale creation times, duplicates
and omissions before applying. Apply validates the whole set under locks
and writes only missing classifications. After interruption, inspect the
same manifest and repeat. Require a successful final check, zero
unclassified records and verified authority configuration everywhere.
Only then may the operator atomically replace the policy with
`enabled` set to true. Repeat the read-only check and confirm `enabled`.

### Roll back or close a broken session offline

Stop accepting new requests. Keep the policy file and operator identity in
place. Atomically change only `enabled` to false and confirm `disabled` on
each host with the first read-only command. Drain all in-flight writers,
including forwarded requests, then inspect outstanding receipts. An uncertain
attempt requires exact readback before another destructive operation.
No marker rewrite, migration or authority call is needed.

For a binary downgrade, roll back senders first, then forwarding services,
then receivers. Keep writers stopped until every route is consistent.
Never resend an uncertain operation through an older peer.

For offline recovery with the current binary, leave enforcement disabled.
Check the target's exact incarnation and local children. Use the existing
termination recovery procedure or [delete a session](#delete-a-session)
with its normal conditions and explicit orphan acknowledgement as needed.
Thaw remains available independently of destructive recovery. A managed
recovery without its original key or proof returns `Reconcile` while
enforcement is on. Reconcile local and external state and repeat the
activation checks before reenabling.
