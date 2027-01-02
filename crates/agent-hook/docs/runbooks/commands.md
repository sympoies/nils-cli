# agent-hook command guide

Operator reference for the [agent-hook CLI](../../README.md).
Normative schemas and invariants live in the [v1 contract](../specs/agent-hook-v1.md).

## Common commands

```bash
agent-hook validate --format json
agent-hook inventory --format json
agent-hook doctor --all --format json
agent-hook setup --product codex --dry-run --format json
agent-hook setup --product codex --apply --format json
agent-hook setup --product claude --remove --dry-run --format json
agent-hook setup --product claude --remove \
  --expected-plan-digest sha256:<digest> --format json
printf '%s' "$PROVIDER_HOOK_JSON" | agent-hook dispatch --product codex
agent-hook completion zsh
```

## Setup preview and provider ownership

Apply requires the preview `plan_digest` when compatibility or drifted managed state
is present. Setup preserves unrelated hooks and provider metadata, migrates
recognized pre-dispatch `agent-session`/runtime-kit handlers, and removes only exact
owned dispatcher entries. `--remove --dry-run` returns the
`remove-dry-run` action without writes; its digest binds the remove operation
and each provider file's exact before/after content or absence. Hermes supports
policy validation and inspection. Native setup reports `unsupported`.

## Consumer prompt hooks

Register a program that receives the prompts of selected managed Codex sessions.
Registration grants persistent trust, so review the preview first:

```bash
agent-hook setup --product codex --consumer example-ledger \
  --consumer-command /opt/example/bin/prompt-hook --consumer-arg=--record \
  --consumer-select AGENT_RUNTIME_EXAMPLE_LEDGER=on --dry-run --format json
```

Check `data.registration`, then repeat the command with
`--apply --expected-plan-digest <plan_digest>` in place of `--dry-run`. Start a
selected session with `agent-session start --env AGENT_RUNTIME_EXAMPLE_LEDGER=on`
after you allowlist that key. Repeat the review after each update of the
executable. To remove only this consumer:

```bash
agent-hook setup --product codex --consumer example-ledger --remove --dry-run --format json
agent-hook setup --product codex --consumer example-ledger --remove \
  --expected-plan-digest sha256:<digest> --format json
```

If a consumer does not run, look for its result code in `agent-session diagnose`.
Selection, limits and codes are in
[Consumer prompt hooks](../specs/consumer-prompt-hooks-v1.md).

## Provider health and setup transactions

Before `doctor` reports an enforceable provider as `converged`, it resolves
every script-backed handler selected by that product's policy and applies the
same regular-file, executable, effective-user-owner, and non-group/world-writable
trust check used immediately before dispatch. Missing or unsafe handlers return
typed `handler-unavailable` or `handler-untrusted` errors.

**Upgrade note.** Affected hosts need a reviewed setup re-apply after upgrading.
Run `agent-hook setup --product <provider> --dry-run --format json` separately
for Claude and Codex. A duplicate Claude permission dispatcher reports
`drifted`. A prior selector forwarded by the current Codex notifier reports
`migration-needed`. Review the groups and apply with
`--apply --expected-plan-digest <plan_digest>` in place of `--dry-run`.
Verify that `doctor` reports `converged` and another preview reports
`would_change: false`. Confirm one current permission check and the original
user notifier arguments where configured.

Codex `config.toml`, compatibility `hooks.json`, the managed dispatcher, and
the authoritative `agent-session activity notify --agent codex` argv are one
reviewed transaction. A singular safe user notifier is composed without a
shell; rollback and remove restore the exact prior bytes and file-presence
state. An audited Codex Computer Use `turn-ended --previous-notify` wrapper
that reaches the exact owned notifier is also composed. Accumulated alternating
wrappers are drift: dry-run keeps `apply_allowed: false`, and only the matching
plan digest may normalize them to one Computer Use wrapper plus one owned
notifier. The successful repair reports `apply_allowed: true`, repeat repair is
a no-op, and remove restores one semantic Computer Use base notifier.

The locked `agent-session.coordination.v1` capability runs inside that same
dispatcher ingress. Ordinary policy aggregation runs first; only an allowed
mutation is admitted, while terminal PostTool/Stop delivery still completes or
preserves reconciliation for an already admitted operation. Its fixed
`session-coordination-guard.py` consumer cannot be replaced through config,
shadow never invokes it, and governed recovery cannot bypass the underlying
issue #676 transaction.

`agent-session.activity.v1` emits a normalized metadata event to
`agent-session activity event`; it never forwards raw provider JSON. For Claude,
activity rules also project bounded model/effort labels and a hashed primary
session identity to the optional `activity hook` ingress. This supplemental
call runs after mandatory activity with a separate 250 ms deadline; old helpers
ignore it and metadata failures cannot change enforcement decisions. Shadow
evaluation skips every side-effecting capability. An unavailable mandatory
activity update keeps the mutation fail-closed. Coordination admission does
not supersede an owner block or an activity failure.

## Governed recovery

Recovery uses a private challenge/authorize/consume lifecycle. Capability
files are exact, expiring, state-bound bearers. Each challenge binds a signed
rule manifest, so recovery from an unavailable config or policy still evaluates
all ungranted rules instead of becoming a global allow. Bearers must never be
printed or placed in persistent config.

See the [v1 contract](../specs/agent-hook-v1.md) for schemas, limits,
aggregation, setup ownership, liveness, and recovery invariants.
