# Consumer prompt hooks

Part of the [agent-hook v1 contract](agent-hook-v1.md).

## Purpose

A consumer is a program outside the policy bundle that needs the original
`UserPromptSubmit` payload of selected managed Codex sessions. `agent-hook
setup --consumer` registers one reviewed consumer. The consumer runs behind the
existing trusted dispatcher. Registration adds no native hook command and does
not change the Codex configuration.

## Why the approval is separate

Codex trusts a hook by its event, matcher, command text and timeout. The trust
record does not cover the executable's content: on codex-cli 0.162.1 and
0.180.0, changed bytes at the same path stay trusted. The dispatcher keeps its
native trust because its command never changes. `agent-hook` owns the approval
of each consumer and enforces it before every run.

Native trust of the dispatcher is still required. The operator grants it once in
Codex. Setup never writes a Codex trust record, and a hook that is not
registered gains no trust from the dispatcher.

## Registration

| Option | Meaning |
| --- | --- |
| `--consumer <NAME>` | Registration name: up to 64 lowercase letters, digits and hyphens |
| `--consumer-command <PATH>` | Absolute path of the executable, without a symlink in any component |
| `--consumer-arg <ARG>` | One literal argument; repeat to keep several in order |
| `--consumer-select <KEY=VALUE>` | `AGENT_RUNTIME_` launch switch that selects a session |

The options work with `--product codex` and `--dry-run`, `--apply`, `--remove`
or `--remove --dry-run`. Apply replaces an existing registration with the same
name. At most four consumers can be registered.

Every apply and removal requires `--expected-plan-digest` from the preview, also
for a first registration. The digest binds the operation, the name and the
complete registry before and after. The registration includes the executable
digest. A plan is stale when the executable, an argument, the selector or any
other registration changed after review. It fails with
`setup-plan-digest-mismatch` and writes nothing.

The policy must render exactly one Codex `UserPromptSubmit` dispatcher.
Otherwise registration fails with `consumer-dispatcher-unavailable`, because the
consumer would run never or more than once for each prompt.

`data` uses `agent-hook.consumer-setup-result.v1`:

| Field | Meaning |
| --- | --- |
| `product`, `action`, `consumer` | The request |
| `status` | State before the action: `missing`, `registered` or `changed` |
| `changed`, `would_change`, `apply_allowed`, `plan_digest` | Same meaning as in the setup result |
| `registration` | `event`, `command`, `args`, `executable_digest` and `select` (`key`, `value`) to review; `null` when a removal finds nothing |

`changed` also means that the executable no longer matches an existing approval.
Arguments appear in the preview and in the registry, so they must not contain
secrets.

## Selection

A session is selected when its session record has the reviewed key and value in
`launch_env`. The record must belong to the current session ID and runtime ID and
to a Codex session. `agent-session start --env KEY=VALUE` writes it, and a resume
or restart keeps it. The launcher accepts only allowlisted keys: add the key to
`AGENT_SESSION_LAUNCH_ENV_ALLOWLIST`, which replaces the default list, where the
launcher runs.

The selector only selects. It grants no trust. An environment variable inherited
from a shared tmux server or a parent session does not select, and a payload
field does not select. A Codex process that a selected session starts itself
carries the same session identity and counts as that session.

## Delivery

For each accepted prompt, the dispatcher runs every selected consumer once, in
name order, and passes the payload bytes on stdin unchanged. Before each run it
checks again:

- the registration against its own approval digest;
- the path for symlinks, ownership and write access by others;
- the content against the approved executable digest.

A mismatch stops execution until the consumer is registered again. A prompt is
not delivered when policy blocks it or when the dispatch itself fails. Shadow
evaluation and the `text` and `json` dispatch formats do not deliver.

A consumer only observes. Its output is discarded, and its failure or its
5-second timeout does not change the decision. Its process group is stopped when
it exits. Each result is recorded on the observation plane without prompt
content:

| Code | Meaning |
| --- | --- |
| `consumer-hook-delivered` | The consumer exited with status 0 |
| `consumer-hook-changed` | The approval no longer matches; the consumer did not run |
| `consumer-hook-failed` | The consumer returned another status |
| `capability-timeout`, `capability-unavailable` | The consumer timed out or could not start |
| `consumer-registry-invalid` | The registry is unreadable or malformed; no consumer ran |

## Storage and lifecycle

Registrations are in
`${XDG_STATE_HOME:-$HOME/.local/state}/agent-hook/consumer-hooks.json` with mode
`0600`. They apply to every Codex configuration directory of the user. Ordinary
setup, repair, launch repair and `doctor` do not read or write this file, so they
can neither drop nor approve a registration.

An update of the consumer is a changed consumer: preview it and register it
again. Removal changes only the named registration and works after the
executable was deleted. Removing the last one deletes the file.

## Security limits

- The approval covers the registered file. It does not cover an interpreter,
  module or other file that the executable loads. Keep those in a location with
  the same protection.
- The checks assume that only the same user or root can change a checked path,
  as for the [provider configuration](provider-setup-recovery-v1.md#setup-ownership-and-rollback).
  They do not defend against a process that already runs as the user.
- The consumer inherits the hook environment, as a native Codex hook does.
