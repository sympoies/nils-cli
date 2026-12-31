# agent-hook v1 contract

Ownership: crate-local canonical specification for `nils-agent-hook` and the
`agent-hook` binary.

## Contract map

| Need | Canonical owner |
| --- | --- |
| Shared schemas, provider ingress, policy registry and writer liveness | This specification |
| Workspace binding, target-scoped authority and recovery | [Workspace leases](workspace-lease-v1.md) |
| DSH finish-line request and response operations | [Finish-line operations](dsh-finish-line-v1.md) |
| Rule precedence, interaction lanes and release skew | [Evaluation and degradation](evaluation-and-degradation-v1.md) |
| Activity helper selection, setup rollback and governed recovery | [Provider setup and recovery](provider-setup-recovery-v1.md) |
| Acceptance RPC ordering and provenance | [Finish-line acceptance](finish-line-acceptance-v1.md) |
| Data policy service | [Data policy](data-policy-v1.md) |

## Purpose and boundary

`agent-hook` is the sole owner of nils-cli-managed Codex and Claude hook
registrations. Provider hooks deliver lifecycle events. Their commands select
the runtime toolchain at execution time and invoke `agent-hook dispatch` for
the provider. The CLI preserves unrelated hooks and provider settings.

## Files and limits

The CLI resolves only absolute XDG roots and rejects relative roots.

| Role | Default | Limit / mode |
| --- | --- | --- |
| user config | `${XDG_CONFIG_HOME:-$HOME/.config}/agent-hook/config.toml` | 64 KiB, regular file, no symlink |
| policy bundle | config-selected absolute path, normally below `${XDG_DATA_HOME:-$HOME/.local/share}/agent-hook/policies/` | 1 MiB, regular file, no symlink |
| runtime state | `${XDG_STATE_HOME:-$HOME/.local/state}/agent-hook/` | directories `0700`, secret files `0600` |
| provider payload | standard input | 1 MiB of metadata; oversized Claude tool results are replaced by a bounded summary |
| workspace-lease request | standard input | 256 KiB, strict duplicate-free JSON |
| workspace-lease state | state-owned per-worktree JSON | 512 KiB, `0600`, keyed private identity |
| workspace-recovery request | standard input | 64 KiB, strict duplicate-free JSON |
| workspace-recovery result | standard output | 192 KiB result data, 512 inspected worktrees, 2,048 inspected dirty paths, 16 KiB per path; arrays carry omitted counts when projected |
| trace | state-owned JSONL | 256 entries, 256 KiB, redacted metadata only |
| rule inventory | one policy bundle | 512 rules, unique IDs |
| reason metadata | one aggregate decision | 64 reasons, 256 bytes per code/message |

For Claude `PostToolUse` and `PostToolUseFailure`, an oversized `tool_response`
or `error` is replaced with `[oversized tool result]` before dispatch. The
remaining metadata stays within 1 MiB. A valid result that previously returned
exit 65 solely for its size can now complete dispatch with exit 0.

Unknown fields are rejected in every persisted/input schema. Service response
envelopes are the compatibility exception: consumers accept additive envelope,
error, and command-result metadata within the same schema version while still
requiring the exact schema version, success state, and mandatory result fields.
Identifiers are ASCII kebab-case, at most 128 bytes. Policy/config digests are
lowercase `sha256:<64 hex>` values over canonical serialized bytes.

## Versioned schemas

Every persisted/input schema has a literal `schema_version` and uses strict
unknown-field handling. Service responses use the additive compatibility rule
above.

- `agent-hook.config.v1`: selected policy path and digest, per-provider mode,
  and rule overrides. It cannot contain commands, bearer material, environment
  assignments, executable paths, or recovery state.
- `agent-hook.policy.v1`: bundle ID/version and ordered typed rules. A rule has
  stable ID, products, events, optional matcher, priority, mode, failure
  posture, override class, and one built-in capability binding. The concrete
  TOML serialization is frozen below.
- `agent-hook.normalized-request.v1`: request ID, product, canonical event,
  optional matcher, bounded target/command/snapshot digests, and public boolean
  facts. Raw prompts, tool input, command strings, paths, session IDs, mailbox
  bodies, environment values, and provider payload fragments are never stored.
  The provider's own Stop re-entry marker (`stop_hook_active`) is projected into
  one public boolean fact. It is trusted in exactly one direction: `true` may end
  a turn that is already looping, and it can never grant authority, release a
  claim, or downgrade a proven owner.
- `agent-hook.finish-line.{open,begin,run,register,admit,observe,verdict,stop,status}.v1`: strict DSH lifecycle
  requests for the native execution-owned finish line. Their
  command result schemas use the matching
  `agent-hook.finish-line.<command>-result.v1` name and the normal
  `cli.agent-hook.finish-line-<command>.v1` service envelope.
- `agent-hook.finish-line.{quiesce,release}.v1`: strict internal DSH cleanup and
  session-retirement requests. Their matching result and service schemas follow
  the same naming rule, but both commands are intentionally absent from public
  help and completion.
- `agent-hook.workspace-lease.{bind,begin,complete,renew,release}.v1`: strict
  native WorkspaceLease provider requests. Matching results use
  `agent-hook.workspace-lease.<command>-result.v1` inside the normal
  `cli.agent-hook.workspace-lease-<command>.v1` service envelope.
- `agent-hook.workspace-lease.{resolve,bind,begin,complete,renew,release}.v2`:
  strict target-scoped WorkspaceLease provider requests. Matching results use
  `agent-hook.workspace-lease.<command>-result.v2` inside the same service
  envelope. The protocol generation is selected by the request schema; a
  declared `version` that disagrees with that schema is rejected as an
  unsupported mixed-version request.
- `agent-hook.workspace-recovery.inspect.v1` and
  `agent-hook.workspace-recovery.verify-handoff.v1`: strict read-only dirty
  checkout inspection and exact clean managed-worktree handoff verification.
  Both return `agent-hook.workspace-recovery.result.v1` inside the matching
  `cli.agent-hook.workspace-recovery-<command>.v1` service envelope.
- `agent-hook.normalized-decision.v1`: aggregate action, ordered reason codes,
  optional bounded context or replacement, shadow observations, config /
  policy digests, and two optional audit fields: `enforcement` (`block`,
  `advise`, or `context`; absent for an allow, warn, or transform aggregate)
  and `downgraded_by` (the
  `<config path> [overrides.<rule id>]` of the `advise` override that
  projected a block; absent when nothing was downgraded).
- `agent-hook.trace.v1`: timing, rule IDs, disposition classes, and digests;
  never raw payload, paths, identities, message content, or capabilities.
- `agent-hook.setup-plan.v2`: product, install/remove operation, owned
  event/matcher groups, role-tagged before/after digests or file absence for
  every provider source, exact plan digest, drift state, and whether apply is
  permitted. Provider hook argv content is omitted.
- `agent-hook.doctor.v1`: product status (missing, compatibility-only, `dual`,
  `migration-needed`, `drifted`, `converged`, `unsupported`, or `unrelated`), owned counts,
  compatibility residue count, digests, policy availability, recovery health,
  registration owner, and whether direct dispatch is supported.
- `agent-hook.inventory.v1`: ordered public rule metadata and effective mode;
  capability parameters and private paths are omitted.
- `agent-hook.recovery-challenge.v1`: random challenge ID, exact product/event,
  target/command/snapshot digests, requested rule IDs, scope, issue/expiry time,
  state revision, and a digest-bound `agent-hook.recovery-manifest.v1` projection
  of every enforceable rule for that product/event.
- `agent-hook.recovery-capability.v1`: capability ID, challenge digest, exact
  binding, scope, expiry, nonce, state revision, and authorization proof digest.
  The capability file is the bearer and is never printed.
- `agent-hook.owner-liveness.v1`: only classification (`active`, `stale`,
  `orphaned`, `unknown`, or `unclaimed`), semantic conflict class, and
  content-free reason codes.
- `agent-session.observation.v1`: the centralized control-plane event plane.
  Dispatch records exactly one terminal event per invocation — including
  outcomes that fail before normalization or policy load — plus non-terminal
  events for a degraded lane, a terminal Stop exit, a crossed broker release
  boundary, and a discarded helper override. Recording is unconditional rather
  than gated behind `--trace`, is independent of any daemon, broker, or
  capability, and is best-effort so it can never block a session. Schema,
  privacy budget, spool bounds, and the diagnostic bundle are normative in
  `agent-session/docs/specs/control-plane-observation-v1.md`.

Service JSON uses the workspace envelope: `schema_version`, `ok`, then `data`;
failures contain `error.code`, `error.message`, and
optional redacted `error.details`. Text is the human default except `dispatch`,
whose default is provider output, and `finish-line` plus `workspace-lease`,
whose default is service JSON. `--format json` always selects the service
envelope.

## Provider normalization and rendering

Codex and Claude support native hooks and policy enforcement. Hermes supports
policy validation and evaluation. Native setup reports `unsupported` for Hermes.
The product values are `codex`, `claude`, and `hermes`.

Supported canonical events are:

- Codex: `SessionStart`, `UserPromptSubmit`, `PermissionRequest`, `PreToolUse`,
  `PostToolUse`, `PostToolUseFailure`, `PreCompact`, `PostCompact`,
  `SubagentStart`, `SubagentStop`, `Stop`, and `Interrupt`.
- Claude: `SessionStart`, `UserPromptSubmit`, `PermissionRequest`, `PreToolUse`,
  `PostToolUse`, `PostToolUseFailure`, `PreCompact`, `PermissionDenied`, `Stop`, `Interrupt`, `StopFailure`,
  `Notification`, `SubagentStart`, `SubagentStop`, `Elicitation`, and
  `ElicitationResult`.

When a Claude adapter supplies `Interrupt`, dispatch records `stop_observed`
with `completion_candidate: true` and `completion_candidate_reason: "interrupted"`.
The session checks the prompt and subsequent idle evidence before settling.
The private archive projection uses the supplied final text or an empty answer
and marks the turn cancelled. No interruption is inferred from a missing hook.

Codex `Interrupt` follows the upstream `interrupt.command.input` schema
(openai/codex `rust-v0.162.1`; identical at `rust-v0.150.0`, which introduced
it) and has no matcher input. Its output admits only `systemMessage`, so
policy may register it for `decision.allow.v1`, `agent-session.activity.v1`,
and runtime-kit handlers only; block, context, and transform capabilities are
rejected as `policy-capability-event-unsupported`. Activity normalization
records an observed `stop_observed` turn event, the same observation as Codex
`Stop`, and requires both `session_id` and `turn_id`; a missing or invalid
identifier fails closed with `provider-hook-correlation-missing` or
`provider-hook-identifier-invalid`, and a closed block renders as
`systemMessage`.

The Codex/Claude/Hermes adapter accepts the event from `--event` or the
provider's documented `hook_event_name`/`event` field and rejects a mismatch.
The following fields supply matcher values.

| Provider events | Matcher input field |
| --- | --- |
| Codex/Claude `SessionStart` | `source` |
| Codex/Claude `PermissionRequest`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure` | `tool_name` |
| Codex/Claude `PreCompact`; Codex `PostCompact` | `trigger` |
| Codex/Claude `SubagentStart`, `SubagentStop` | `agent_type` |
| Claude `Notification` | `notification_type` |
| Claude `Elicitation`, `ElicitationResult` | `mcp_server_name` |
| Claude `StopFailure` | `error`, optional `last_assistant_message` for fixed OAuth revocation classification, and `agent_id` to exclude subagent failures |

Correlation identities are read from the provider's own fields and projected
into opaque local ids; raw provider values never leave the adapter. The session
identity comes from `session_id`, or `session_key` when that is the provider's
name for it. The turn identity comes from `turn_id`, falling back to `prompt_id`
for Claude, which is the field Claude actually emits and which stays stable
across the turn's own `Stop` and idle `Notification` events.

Path-bearing mutation inputs are normalized before rule evaluation. `Write`,
`Edit`, and `MultiEdit` require exactly one non-empty `path` or `file_path`;
`NotebookEdit` requires `notebook_path`; and Codex `apply_patch` requires its
native `tool_input.command` string to contain a bounded, structurally complete
patch whose `Add File`, `Update File`, `Delete File`, and `Move to` directives
are all mapped. The undocumented `tool_input.patch` alias is not accepted.
Relative targets require an absolute provider execution directory. Missing,
ambiguous, malformed, oversized, or only partially mapped targets fail closed
as `provider-target-untrusted` rather than falling back to the execution
checkout.

Existing targets and the nearest existing ancestor of a new target
are resolved through one fail-closed binding resolver before ownership and
recovery evaluation. This includes final and intermediate symlinks: a path in
one checkout that resolves into another checkout is classified and bound to
the effective checkout, while dangling, cyclic, or otherwise ambiguous links
are rejected. Multi-target requests retain every distinct effective target for
owner-liveness evaluation and bind recovery to a deterministic target-set
digest. The v2 binding domain and ordinary canonical non-symlink single-target
digests remain unchanged. Raw target paths are never serialized in the
normalized request, decision, trace, or recovery artifact.

Owner-liveness evaluates every distinct target checkout plus the execution
checkout and returns the strongest result; an active foreign owner therefore
cannot be masked by a self-owned or unclaimed target.

Built-in semantic-conflict and owner-liveness admission applies only to a
managed process. When `AGENT_SESSION_ID`, `AGENT_SESSION_RUNTIME_ID`,
`AGENT_SESSION_STATE_DIR`, `AGENT_SESSION_COORDINATION_MODE`,
`AGENT_SESSION_CAPABILITY_FILE`, and `AGENT_SESSION_CHECKPOINT_FILE` are all
absent, both capabilities return `allow` with `coordination-unmanaged` without
loading or classifying registry owners, and the coordination transaction is not
invoked. Presence of any of those selectors without a complete session ID and
runtime incarnation is not unmanaged; it retains the conservative managed
failure posture. Environment-only advisory or off hints never downgrade an
untrusted managed identity.

A matcher on any other product/event pair is rejected during policy validation.
A policy matcher is either
one literal token or an anchored alternation expression such as
`Write|Edit|NotebookEdit|MultiEdit|apply_patch`; each atom is compared to the
entire normalized matcher. The only expression operator is `|`. Empty atoms,
duplicates, more than 64 atoms, and regex/glob/grouping/escape constructs are
invalid. Setup renders the original validated expression as one provider group
matcher, preserving registration grouping and order; it does not explode the
expression into per-tool rules. Oversized input, invalid UTF-8/JSON,
unsupported events, duplicate object keys, or unknown normalized fields fail
before rule evaluation. When ordinary config cannot be loaded, an exact valid
recovery capability evaluates its signed rule manifest and preserves every
ungranted rule instead of producing a global allow.

Provider rendering maps one normalized aggregate result to the event-native
output algebra. `PreToolUse` transforms render `permissionDecision = "allow"`
with `updatedInput`; Claude `PermissionRequest` transforms use
`decision.updatedInput`; Claude `PostToolUse` transforms use
`updatedToolOutput`; `PermissionRequest` decisions render
`decision.behavior = "allow" | "deny"`; Claude elicitation blocks render
`action = "decline"`; and other blocking events use the provider's documented
event-appropriate decision shape. Provider payloads that cannot be normalized
safely produce no stdout, a concise stderr diagnostic, and exit `2` so the
provider applies its native blocking fallback. Runtime or service-format
failures use exit `1`; successful provider-native decisions use exit `0`.

`dispatch --format json` returns the normalized decision envelope and does not
return raw provider content.

## Native workspace lease

See [Workspace leases and recovery](workspace-lease-v1.md#native-workspace-lease).

### Protocol v2: target-scoped repository authority

See [Workspace leases and recovery](workspace-lease-v1.md#protocol-v2-target-scoped-repository-authority).

## Native workspace recovery

See [Workspace leases and recovery](workspace-lease-v1.md#native-workspace-recovery).

## Native DSH finish line

`agent-hook finish-line <command> --format json` reads exactly one strict JSON
object from standard input. Version 1 accepts only `product = "dsh"`; every
request carries bounded non-space ASCII `session_id` and `turn_id` values plus
an absolute, already-canonical, non-symlink `cwd`. That value must be the exact
Git top-level resolved independently from both the request and the running
process; nested directories, nested repositories, unrelated repositories, and
non-repositories fail closed. Input is capped at 64 KiB; duplicate keys and
unknown fields fail with exit `65`. Every successful response carries the same
opaque `correlation_id` for one product/repository/session binding; consumers
must reject lifecycle responses whose correlation changes.

Finish-line commands default to the versioned service JSON envelope; text is
available only through an explicit `--format text` selection. Recoverable exit
`69`/`75` errors include typed `retryable`, `next_action`, and bounded
`recovery` details.

The DSH plugin routes every foreground Bash request through a non-executing
`run` probe before any execution. It rejects background Bash before invoking
the finish-line service. This is an integration boundary: the public
finish-line request does not accept a caller assertion that a command was
foreground, background, completed, or successful.

The public CLI surface is exactly `open`, `begin`, `run`, `register`, `admit`,
`observe`, `verdict`, `stop`, and `status`. Hidden `quiesce` and `release`
commands exist only for DSH cancellation, failed-execution cleanup, and
authenticated disposed-session retirement. Both are deliberately absent from
public help and completion. The four acceptance commands use the exact wire,
ordering, provenance, verdict, privacy, recovery, and compaction contract in
[`finish-line-acceptance-v1.md`](finish-line-acceptance-v1.md).

The request and response contracts are in [DSH finish-line operations](dsh-finish-line-v1.md).

## Serialized policy and capability registry

Policy bundles are strict TOML. This is the canonical serialized v1 shape;
unknown keys at every level are errors. Products/events are arrays so the same
stable rule can cover overlapping provider ingress. Capability-specific keys
live in the inline `capability` table and are rejected for a different ID.

```toml
schema_version = "agent-hook.policy.v1"
bundle_id = "runtime-kit"
version = "2026.07.20.1"

[[rules]]
id = "runtime.session-start-healthcheck"
products = ["codex", "claude"]
events = ["SessionStart"]
priority = 100
mode = "enforce"
failure_posture = "closed"
override_class = "locked"
capability = { id = "runtime-kit.handler.v1", handler_id = "session-start-healthcheck" }
```

The stable built-in capability ID set for policy v1 is closed:

- `decision.allow.v1` (`reason_code`)
- `decision.warn.v1` (`reason_code`, `message`)
- `decision.block.v1` (`reason_code`, `message`)
- `decision.context.v1` (`reason_code`, `text`)
- `decision.transform.v1` (`reason_code`, `replacement`)
- `agent-session.activity.v1` (`reason_code`)
- `agent-session.owner-liveness.v1` (`reason_code`, optional
  `legacy_ttl_seconds`, maximum 900)
- `agent-session.semantic-conflict.v1` (`reason_code`)
- `agent-session.coordination.v1` (`reason_code`)
- `execution.read-only.v1` (`reason_code`, optional `fallback_handler_id`)
- `runtime-kit.handler.v1` (`handler_id` from the compiled v1 allowlist)

`execution.read-only.v1` evaluates only `PreToolUse` requests through the
same-release operation-effect verifier. Enforce mode admits only an exact,
fresh descriptor whose producer, cwd, target, argv, provider effect, and
OS-enforcement contract verify; missing, malformed, unsupported, mismatched,
or mutation evidence blocks. Shadow mode runs the same verification but records
only the redacted observation and cannot change admission.

An enforce rule may set `fallback_handler_id = "pre-edit-intent-gate"` only
when it is fail-closed and locked and each product/event/matcher binding has
exactly one later-priority enforce, fail-closed, locked
`runtime-kit.handler.v1` rule for that handler. A verified read-only operation
then bypasses only that paired rule; every other selected rule still evaluates.
Missing, malformed, unsupported, mismatched, or mutation evidence falls through
to the paired project-development handler instead of creating an aggregate
block. The paired handler's native result remains authoritative. No other
handler ID or shadow/downgradable pairing is valid.

`runtime-kit.handler.v1` is not arbitrary execution. The binary maps the
handler ID through a compiled allowlist to one exact runtime-kit-owned handler
basename and resolves it only below the active provider's owned hook directory.
The v1 allowlist is:

`agent-scope-lock-guard`, `block-agent-artifact-routing`,
`block-claude-coauthor-trailer`,
`block-direct-git-commit`, `block-direct-git-worktree`,
`block-direct-pr-create`, `block-direct-python`,
`block-privileged-containers`, `block-project-memory-write`, `block-sensitive-file-reads`,
`block-unsafe-default-delivery`, `block-unsafe-tmux-cleanup`,
`checkout-lease-guard`, `finish-line-record`, `foreground-bash-limit`, `forge-label-reminder`,
`mcp-secret-scan`, `memory-write-principle-reminder`,
`portable-paths-scan`, `pre-edit-intent-gate`, `remote-ssh-advisory`,
`semantic-commit-body-gate`, `session-start-healthcheck`,
`skill-usage-reminder`, `stop-finish-line-gate`, `stop-pre-pr-reminder`,
and `user-prompt-agent-docs`.

Handler resolution selects the compiled `.py` or `.sh` suffix and rejects
symlinks, non-regular files, and owner or permission drift. Each invocation
receives the original bounded provider JSON. Each regular executable capability
reserves one of 20 invocations and uses the remaining 512 KiB aggregate output
budget, even when it shares a process. Runtime-kit handler stdout also has a
256 KiB per-handler limit. The policy cannot specify a path, interpreter, argv,
environment assignment, shell fragment, timeout, or digest.

A policy bundle can set the top-level field `python_runner = true` to use
`event-runner.py` for its Python invocations. Each dispatch starts the runner
when the first selected Python handler is executed. Rust validates the runner
and each allowlisted handler in the provider's owner-controlled hook directory,
then sends the bounded payload and requests one handler at a time in policy
order. The runner returns each handler's exit status and bounded stdout using
the [runtime-kit framed protocol](https://github.com/sympoies/agent-runtime-kit/pull/453).
Shell handlers and bundles without the opt-in use standalone processes.

Each handler invocation has its own five-second deadline. A runner transport
failure terminates its process group and applies the current rule's failure or
timeout posture. Any later Python request starts a fresh runner. Dispatch
terminates the remaining runner group at event completion. Standalone
invocations retain their isolated process group and descendant cleanup.

`AGENT_HOOK_HANDLER_TIMEOUT_MS` shortens that deadline for the invoking
process. Zero or unparsable values are ignored. Tests use it to exercise timeout
postures without waiting five seconds.

Shadow mode skips handler execution. Adding another handler requires a new
nils-cli release or a new versioned capability ID.

For Codex and Claude, `doctor` resolves every policy-referenced
`runtime-kit.handler.v1` and `agent-session.coordination.v1` handler before an
otherwise converged provider is reported healthy. It also validates the runner
when the bundle opts in and references a Python handler. Activation health and
immediate pre-execution validation share one trust predicate: the resolved
handler must be a regular file, executable by its effective-user owner, and
have no group/world write bits. Any failures are collected before returning a
typed `handler-unavailable` or `handler-untrusted` error; the diagnostic names
each affected handler without exposing its private resolved path.

`agent-session.coordination.v1` is a separate typed after-policy capability,
not another configurable handler ID. It resolves only the exact
`session-coordination-guard.py` consumer below the active provider's owned hook
directory, applies the same type/owner/mode/output protections, and passes the
original bounded provider payload. A dispatch can select at most one such rule.
A blocked pre-tool decision skips the consumer. Terminal events retain their
coordination gate. The consumer requests the same runner when the bundle opts
in and gets its own handler deadline and 256 KiB output limit. The policy
cannot select another command, path, arguments, environment assignment, or
timeout through this capability.

## Deterministic evaluation

See [Policy evaluation and degradation](evaluation-and-degradation-v1.md#deterministic-evaluation).

## Interaction lanes and degradation

See [Policy evaluation and degradation](evaluation-and-degradation-v1.md#interaction-lanes-and-degradation).

## Release compatibility

See [Policy evaluation and degradation](evaluation-and-degradation-v1.md#release-compatibility).

## Activity helper resolution

See [Provider setup, activity and recovery](provider-setup-recovery-v1.md#activity-helper-resolution).

## Setup ownership and rollback

See [Provider setup, activity and recovery](provider-setup-recovery-v1.md#setup-ownership-and-rollback).

## Governed recovery

See [Provider setup, activity and recovery](provider-setup-recovery-v1.md#governed-recovery).

## Coordination and writer liveness

The built-in `owner-liveness` capability lazily reads one bounded #676
coordination projection only when a selected enforced rule needs it. The
projection and heartbeat/fingerprint verifier live in `nils-common` and are
shared with the producer. Sidecar heartbeat evidence, not the registry's
projection timestamp, authenticates freshness. It validates ownership and permissions and
returns only public classifications. Active foreign writers and definite
semantic conflicts block. Stale clean ownership may be reclaimed atomically by
the owning coordination primitive. Dirty ownership requires governed adoption
or exact recovery. Orphaned and unknown evidence remain visible and
conservative. Compatibility state without broker evidence uses a documented bounded
compatibility TTL, never the historical eight-hour value as the primary
decision.

Crash, missing Stop, child exit, restart, stale heartbeat, key rotation,
concurrent contenders, and recreated-target evidence must not silently turn an
active/unknown owner into clear. Mailbox contents, raw session identity, host,
checkout path, and capability values never enter dispatch output or trace.

Semantic conflict is never accepted from a Codex or Claude payload field.
`agent-session.semantic-conflict.v1` derives its classification from the
private, owner/mode-validated #676 registry, the current managed principal's
ready/fresh broker incarnation, and active work-context claims. Exact worktree,
provider-reference, or overlapping scope evidence is definite; an incomplete
registry, missing authenticated current claim, stale peer universe, or only
repository-level uncertainty is `unknown`/`potential` and advisory. Only a definite authenticated conflict blocks. A forged provider field named
`semantic_conflict` is ignored and never upgrades or downgrades the derived
classification.

For a managed current principal, both coordination capabilities honor the
durable session mode. `advisory` downgrades coordination blocks to warnings,
`enforce` retains typed denial, and `off` does not participate. A downgrade is
accepted only when the private session record matches the current session and
runtime incarnation, its mode matches the fresh broker projection when one is
available, and any exported `AGENT_SESSION_COORDINATION_MODE` value agrees.
The environment value is a consistency hint, never downgrade authority by
itself. Missing, malformed, stale, or mismatched authority retains the
fail-closed/enforce behavior; a trusted durable advisory/off record may still
apply its non-denying failure posture when the registry is unavailable.

## Exit codes

- `0`: successful operation or provider allow/warn/context result.
- `1`: runtime failure or provider block.
- `64`: invalid CLI use.
- `65`: invalid config, policy, provider input, drift, or recovery data.
- `69`: required provider/setup resource or lock is temporarily unavailable.
- `75`: concurrency/lock contention suitable for bounded retry.

Claude PermissionDenied is observational progress and is registered by managed
Claude setup. It reports auto-mode denial, not a manual dialog denial. For
Claude `PreToolUse`, `PermissionRequest`, `PostToolUse`, `PostToolUseFailure`
and `PermissionDenied` (except `AskUserQuestion`), the activity event carries a
`tool_call` member without raw content, built by `agent_hook::tool_call::evidence`: the
phase, a runtime-scoped projection of `tool_use_id`, a runtime-scoped
projection of the tool name and `tool_input`, a bounded tool name, and
`subagent: true` when the hook fired inside a subagent. The input and the raw ids never leave the hook, and malformed optional fields omit
the member without failing the event.

`agent-session` correlates a request to
its call with it; see the turn-state contract. Uncorrelated approvals keep the
conservative latch cleared by same-turn terminal evidence. Registration stays
owned by managed setup; this change adds no event, and approval correlation
needs the `PreToolUse` and result hooks registered for the tool.

An `agent-hook` that emits `tool_call` or its `subagent` member requires an
`agent-session` that accepts it. An older `agent-session` rejects the event, and the resulting
`session-activity-failed` blocks mutating Claude tool calls under enforce
coordination, so install the two together.
