# Serve session modes v1

Part of [Serve API v1](serve-api-v1.md). Its scope and shared rules also apply here.

A session mode says how a harness runs. It is separate from the record's `mode`
field, which is `interactive` or `run` and is unchanged by this contract.

| Mode | Meaning |
| --- | --- |
| `terminal` | The harness runs its terminal interface in the managed pane. |
| `structured` | The daemon talks to the harness over a protocol. The session has no terminal view. |

Only Claude and agy have session modes. Claude `structured` is not available.
agy runs `structured` only. A mode never falls back to the other one.

## Capability

`GET /sessions` reports `data.capabilities.session_modes`, keyed by `claude`
and `agy`. Codex is not listed.

```json
{
  "claude": {
    "default": "terminal",
    "modes": [
      { "id": "terminal", "supported": true },
      { "id": "structured", "supported": false, "reason_code": "structured-not-available" }
    ]
  },
  "agy": {
    "default": "structured",
    "modes": [
      { "id": "terminal", "supported": false, "reason_code": "terminal-not-supported" },
      { "id": "structured", "supported": true }
    ]
  }
}
```

`reason_code` is present only when `supported` is `false`. `default` is a
supported mode. It is `null` when no mode is supported, or when the
[host default](#host-default) names a mode the host does not support or cannot
be read.

A Claude entry of `data.agent_profiles` carries its own `session_modes` object
with the same shape. A launch profile can point at another backend, so it
supports `terminal` only, which is also its default.

agy `structured` is supported exactly when `agy_create` is `true`; see
[observation](serve-observation-v1.md).

### Reason codes

| `reason_code` | Meaning |
| --- | --- |
| `terminal-not-supported` | This harness never runs in a terminal. |
| `profile-not-supported` | A Claude launch profile runs in a terminal only. |
| `structured-not-available` | This host does not offer structured Claude sessions. |
| `provider-cli-missing` | No runnable provider CLI was found. |
| `provider-cli-unsupported-version` | The provider CLI is older than the supported minimum. |
| `provider-cli-check-failed` | The provider CLI did not pass the launch checks. |

## Host default

The Claude default is a setting of the host, read on each request, so it can be
changed without a release or a restart. It is the file `session-modes.json` in
the agent-session state directory:

```json
{ "claude_default": "terminal" }
```

The values are `terminal` and `structured`. Without the file, or without the
key, the default is `terminal`. HTTP create, `agent-session start` and Console
start all use the default of the host that creates the session.

If the file exists but cannot be read or parsed, `GET /sessions` still succeeds
with `claude.default: null`, a create that would use the setting fails with
`session-mode-config-invalid`, and a create that names a supported mode still
works. agy is not affected.

Changing the default does not change existing sessions. Two kinds of create do
not use it and default to `terminal`: an import or resume of an existing
conversation, and a Claude launch profile. agy has no setting.

## Create

`POST /sessions` accepts an optional `session_mode`, and `agent-session start`
accepts `--session-mode`. An explicit `null` means the field is absent. The host
checks the mode before it creates a record, lock, journal entry or tmux
session.

| Error code | HTTP | When |
| --- | --- | --- |
| `invalid-session-mode` | 400 | The value is not `terminal` or `structured`. |
| `session-mode-not-selectable` | 400 | A `session_mode` was sent for Codex or another harness without modes. |
| `session-mode-unsupported` | 422 | The requested or default mode is unsupported. `error.details.reason_code` says why. |
| `session-mode-resume-unsupported` | 422 | `structured` was requested with `provider_resume_id` or a resume. |
| `session-mode-config-invalid` | 422 | The create would use the host default, and `session-modes.json` cannot be read or parsed. |

A request without `session_mode` starts Claude in its default mode and agy in
`structured`. For agy it then fails only with the codes of the agy launch checks.

Console start forwards `session_mode` to the target host and fails with
`session-mode-unconfirmed` (exit 20, the session exists) unless the created
session reports the requested mode.

## Session projection

List rows and single-session responses of Claude and agy sessions carry
`session_mode`. It is written to the record at creation and does not change on
restart, resume or account switch. A record without it derives it: agy is
`structured`, interactive Claude is `terminal`. Codex sessions and Claude `run`
records have no `session_mode`.

A `structured` session also carries:

- `terminal: "none"`: there is no terminal view.
- `terminal_input: "read_only"`: terminal writes are refused with
  `session-terminal-input-read-only`.
- `session_controls`: eight booleans that say what the session's runtime
  supports. They do not say that the action is allowed at this moment.

A `terminal` session has none of these three fields, and clients treat it as
they treat a session from a host without session modes.

| `session_controls` key | agy |
| --- | --- |
| `images` | `false` |
| `model_change` | `false` |
| `account_switch` | `false` |
| `interrupt` | `true` |
| `permission_answers` | `false` |
| `resume` | `true` |
| `restart` | `false` |
| `clear` | `true` when the running bridge supports in-place clear |

agy keeps its read-only attach command and attach route as a diagnostic view of
the bridge pane.
