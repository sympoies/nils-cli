# codex-cli Diag/Auth JSON Contract v1

## Purpose

This document extends `docs/specs/cli-service-json-contract-guideline-v1.md` for service-consumed
JSON output from:

- `codex-cli diag rate-limits` (single/all/async)
- `codex-cli auth login|use|save|remove|refresh|auto-refresh|status|current|sync|remote pull`
- `codex-cli prompt-segment status`

Human-readable output remains the default UX. JSON mode must be explicit through
`--format json`. Existing hidden `--json` aliases still parse until the scheduled
[N4](https://github.com/sympoies/nils-cli/issues/3076) 2.0.0 removal slice lands.

## Schema Versions and Command Paths

| Surface | Canonical `command` | `schema_version` | Success payload key |
| --- | --- | --- | --- |
| diag rate-limits (single) | `diag rate-limits` | `codex-cli.diag.rate-limits.v1` | `result` |
| diag rate-limits (all/async) | `diag rate-limits` | `codex-cli.diag.rate-limits.v1` | `results` |
| auth login | `auth login` | `codex-cli.auth.v1` | `result` |
| auth use | `auth use` | `codex-cli.auth.v1` | `result` |
| auth save | `auth save` | `codex-cli.auth.v1` | `result` |
| auth remove | `auth remove` | `codex-cli.auth.v1` | `result` |
| auth refresh | `auth refresh` | `codex-cli.auth.v1` | `result` |
| auth auto-refresh | `auth auto-refresh` | `codex-cli.auth.v1` | `result` |
| auth status | `auth status` | `codex-cli.auth.v1` | `result` |
| auth current | `auth current` | `codex-cli.auth.v1` | `result` |
| auth sync | `auth sync` | `codex-cli.auth.v1` | `result` |
| auth remote pull | `auth remote pull` | `codex-cli.auth.v1` | `result` |
| prompt-segment status | `prompt-segment status` | `codex-cli.prompt-segment.v1` | `result` |

Auth surfaces use one shared schema contract: `codex-cli.auth.v1`. Prompt-segment readiness
uses `codex-cli.prompt-segment.v1` because it reports prompt/cache state rather than auth
state alone.

## Required Envelope Rules

Top-level required keys (stable):

- `schema_version`: string
- `command`: canonical command path string (table above)
- `ok`: boolean

Success envelope:

- `ok=true`
- exactly one of:
  - `result` for single-target/single-entity responses
  - `results` for collection responses

Command-level failure envelope (no usable payload):

- `ok=false`
- `error` object with:
  - `code` (stable machine code)
  - `message` (human-readable summary)
  - optional `details` (structured diagnostics)
- `result`/`results` must not be present for a command-level failure.
  A completed collection is different: it retains `results` even when its
  aggregate `ok` is false.

Partial failure rule:

- Live `diag --all` and `diag --async` collection runs return every per-account
  result. If any account fails, the process exits nonzero and the collection
  has `ok=false` with `results`, rather than a top-level `error`. Mixed and
  all-failed lists both preserve each account's `ok`, `status`, and classified
  reason. Consumers must inspect account results independently of aggregate `ok`.
- Cached async reads can return `ok=true` with per-item cache misses; account
  results still own their individual status.
- Auth workflows that include per-target outcomes may likewise have top-level
  `ok=true` with failures in `result.targets`.
- Command-level failure that prevents a usable payload returns `ok=false` with
  top-level `error`.

Sensitive data rule:

- Never emit local secrets/tokens (`access_token`, `refresh_token`, raw auth headers, private keys)
  in either success or failure payloads. Status payloads may expose boolean presence
  flags such as `has_oauth_access_token`; they must not expose the token value.
- `diag rate-limits` emits only an allowlisted usage projection in informational
  `raw_usage`: a known plan type, safe rate-limit booleans, and numeric window
  fields. Arbitrary upstream identity, credential, and additive fields are not
  forwarded.

## Stable vs Informational Fields

Stable (safe for strict parsing):

- Top-level: `schema_version`, `command`, `ok`, `result|results|error`
- Error envelope: `error.code`, `error.message`, optional `error.details`
- Diag:
  - top-level `mode` (`single`) for single mode
  - top-level `mode` (`all` or `async`) for collection mode
  - `result.target_file`, `results[*].target_file`
  - `results[*].name`
  - `results[*].status` (`ok|error`)
  - `summary.non_weekly_label`, `summary.non_weekly_remaining`,
    `summary.weekly_remaining`, `summary.weekly_reset_epoch`,
    `summary.non_weekly_reset_epoch`
  - `results[*].provider` (`codex`)
  - optional `result.reset_credits.available_count` and
    `results[*].reset_credits.available_count` (non-negative integer)
  - `results[*].windows[*].label`, `used_percent`, `remaining_percent`,
    optional `reset_at_epoch`
- Auth:
  - `auth login`: `method` (`chatgpt-browser|chatgpt-device-code|api-key`),
    `provider` (`chatgpt|openai-api`), `completed`
  - `auth use`: `target`, `matched_secret`, `applied`, `auth_file`
  - `auth use`, `auth login`, `auth remote pull` and remote `auth refresh` or `auth auto-refresh` include
    `result.archived_files` when they archived an unsaved login. It lists the paths of the new files.
    `auth login` can list two, one for the configured active file and one for the
    upstream file. The array is omitted when nothing new was written, also when an identical login was already archived.
    The same paths go to stderr, one line each, so they are also known when the upstream login fails.
  - `auth save`: `auth_file`, `target_file`, `saved`, `overwritten`
    (`true` when an existing target file is replaced)
  - `auth remove`: `target_file`, `removed`
  - `auth refresh`: `target_file`, `refreshed`, `synced`, and `refreshed_at` when the refresh time is known
    - remote-authority mode may additionally include `remote_sync`, `remote_ssh`, and `remote_name`
  - `auth auto-refresh`: `enabled`, `refreshed`, `skipped`, `failed`, `min_age_days`, `targets[*]`
  - `auth use`, `auth refresh` and `auth auto-refresh` also include `result.refused` when a nested sync keeps a stored login
    unchanged. Each entry has the same `file` and `reason` as `auth sync`. Auto-refresh includes refusals from both its initial
    sync and the sync after refreshing the active login. A successful command can still have refusals. The array is omitted
    when empty.
  - `auth status`: `authenticated`, `prompt_segment_authenticated`, `auth_kind`,
    `reason`, `exists`, `readable`, `parse_ok`, credential presence booleans
  - `auth current`: `auth_file`, `matched`, `matched_secret`, `match_mode`, and optional `email` from the matched stored login's identity claims
  - `auth sync`: `auth_file`, `synced`, `skipped`, `failed`, `updated_files`, and
    `refused[*]` (`file`, `reason`) for same-identity secrets kept unchanged to
    protect their refresh token. Each refusal counts once toward `skipped` and leaves the secret and timestamp unchanged.
    - If sync cannot read the active login or determine its identity, it exits successfully with one skip,
      zero updates and zero failures. Text mode stays silent. Stored credentials and timestamps stay unchanged.
    - `active-missing-refresh-token` means the active login lacks a usable refresh token.
    - `active-older-than-secret` means the active login has an earlier `last_refresh`.
    - `refresh-order-unknown` means either time is missing, blank or invalid, or the times denote the same instant
      with different refresh tokens. Check the login before explicitly replacing it with `auth save --yes <name>`.
    - `secret-changed` means the stored bytes changed between the identity read and the digest check. Run sync again
      to compare the current files.
    - Equal valid times with the same token permit replacement. Identical files are ordinary skips.
      Empty `updated_files` and `refused` arrays are omitted.
  - `auth remote pull`: `ssh`, `name`, `access_only`, `write_active`, `auth_file`,
    `has_oauth_access_token`, `has_oauth_refresh_token`
- Prompt segment:
  - `prompt-segment status`: `enabled`, `authenticated`, `prompt_segment_authenticated`,
    `cache_exists`, `cache_stale`, `would_render`, `reason`

`prompt_segment_authenticated` is true only when an OAuth access token is present, because
the prompt segment reads the ChatGPT usage endpoint directly.

`windows` is the authoritative usage-window collection. Each well-formed upstream
window is emitted independently, so the collection may contain zero, one, or two
items. When at least one window exists, the compatibility `summary` object is present;
fields for an absent sibling window are `null` (reset fields may be omitted). When
`windows` is empty, `summary` is omitted. Consumers must not infer a 5-hour window when
only the weekly window is present.

The current `summary` duplicate is scheduled for removal with supported consumers
in [N8](https://github.com/sympoies/nils-cli/issues/3080), in the same 2.0.0 train;
this policy update does not change the emitted payload.

Informational (do not hard-depend for schema validation):

- `raw_usage` (allowlisted upstream usage projection; shape may evolve)
- Optional additive metadata (`source`, timestamps, debugging hints)
- Human-display-oriented strings inside `error.details`

`reset_credits` is live capability metadata. It is emitted only when the
upstream object contains a non-negative integer `available_count`; absent,
negative, fractional, string, null, or malformed values are omitted without
discarding otherwise valid windows. Cached results omit it and consumers must
not interpret absence as zero. Live diagnostics prefer the dedicated
`/wham/rate-limit-reset-credits` details response and fall back to the
`/wham/usage` value if that request fails or does not contain a valid count.
With `--usage-only`, live results instead contain `reset_credits: {"status": "not_queried"}`
without `available_count`; no reset-credit details request is sent, even when
the usage response contains a count.

Provider usage failures may carry additive `reason_code` on a per-account
`result`. Command-level errors carry the same value under
`error.details.reason_code`. The stable vocabulary shared with Claude usage is:
`auth_required`, `auth_expired`, `billing_past_due`,
`subscription_inactive`, `organization_disabled`, `permission_denied`,
`rate_limited`, `service_unavailable`, `timeout`, and `unknown`. The helper
classifies provider responses locally and does not include raw failure bodies in
the error message.

## Compatibility Rules (v1)

- Additive fields are allowed within `codex-cli.diag.rate-limits.v1`, `codex-cli.auth.v1`,
  and `codex-cli.prompt-segment.v1`.
- Renaming/removing/changing semantics of stable fields is breaking and requires a new schema
  version.
- Informational fields may be added/adjusted, but must not break stable field interpretation.
- Migrate supported producers, consumers, docs and mutable records together,
  then delete prior forms under the repository-only rule in `DEVELOPMENT.md`.
  Preserve immutable provenance; only a release-owner-approved adjacent-release
  cross-host wire/state window may have a concrete release fence and hard expiry.

### Stored secret names

A stored secret name (`<name>` or `<name>.json` in `CODEX_SECRET_DIR`) that
the account tooling resolves follows the shared account nickname rule
`[A-Za-z0-9][A-Za-z0-9._-]{0,63}`. It used to also accept a leading `.`, `_`,
or `-` and names longer than 64 bytes. Such a name is now ignored where secret
names are discovered (`account select` candidates, inferring the remote name
for the active login) and rejected where one is given (`auth remote pull
--name`, `CODEX_AUTH_REMOTE_NAME`). Rename those secrets to a valid nickname.

## Examples

### diag rate-limits (single, success: `result`)

```json
{
  "schema_version": "codex-cli.diag.rate-limits.v1",
  "command": "diag rate-limits",
  "mode": "single",
  "ok": true,
  "result": {
    "provider": "codex",
    "target_file": "alpha.json",
    "source": "network",
    "summary": {
      "non_weekly_label": "5h",
      "non_weekly_remaining": 94,
      "weekly_remaining": 88,
      "weekly_reset_epoch": 1700600000,
      "non_weekly_reset_epoch": 1700003600
    },
    "windows": [
      {
        "label": "5h",
        "used_percent": 6,
        "remaining_percent": 94,
        "reset_at_epoch": 1700003600
      },
      {
        "label": "Weekly",
        "used_percent": 12,
        "remaining_percent": 88,
        "reset_at_epoch": 1700600000
      }
    ],
    "reset_credits": {
      "available_count": 3
    },
    "raw_usage": {
      "rate_limit": {}
    }
  }
}
```

### diag rate-limits (single, no active window)

```json
{
  "schema_version": "codex-cli.diag.rate-limits.v1",
  "command": "diag rate-limits",
  "mode": "single",
  "ok": true,
  "result": {
    "provider": "codex",
    "name": "alpha",
    "target_file": "alpha.json",
    "status": "ok",
    "ok": true,
    "source": "network",
    "windows": []
  }
}
```

### diag rate-limits (all/async, partial failure: `results`)

```json
{
  "schema_version": "codex-cli.diag.rate-limits.v1",
  "command": "diag rate-limits",
  "mode": "all",
  "ok": false,
  "results": [
    {
      "name": "alpha",
      "provider": "codex",
      "target_file": "alpha.json",
      "status": "ok",
      "ok": true,
      "source": "network",
      "summary": {
        "non_weekly_label": "5h",
        "non_weekly_remaining": 94,
        "weekly_remaining": 88,
        "weekly_reset_epoch": 1700600000,
        "non_weekly_reset_epoch": 1700003600
      },
      "windows": [
        {
          "label": "5h",
          "used_percent": 6,
          "remaining_percent": 94,
          "reset_at_epoch": 1700003600
        },
        {
          "label": "Weekly",
          "used_percent": 12,
          "remaining_percent": 88,
          "reset_at_epoch": 1700600000
        }
      ],
      "raw_usage": {
        "rate_limit": {}
      }
    },
    {
      "name": "beta",
      "provider": "codex",
      "target_file": "beta.json",
      "status": "error",
      "ok": false,
      "reason_code": "auth_required",
      "error": {
        "code": "missing-access-token",
        "message": "missing access_token in beta.json",
        "details": {
          "target_file": "beta.json",
          "reason_code": "auth_required"
        }
      }
    }
  ]
}
```

When no explicit `CODEX_SECRET_DIR` is configured and the default nils-managed
secret store is missing or empty, `diag rate-limits` may fall back read-only to
official Codex auth (`$CODEX_HOME/auth.json`, or `$HOME/.codex/auth.json` when
`CODEX_HOME` is unset). Explicit env/config overrides and nils-managed secrets
still take precedence.

`diag rate-limits` persists usage only in the prompt-segment cache. It never
reads or updates `codex_rate_limits` in a login. With `--no-refresh-auth`, the
command leaves credential files byte-for-byte unchanged. Without that flag,
authentication refresh and active-login synchronization can still update
credentials independently of usage storage.

Diagnostics, prompt segments and account selection share Codex `.kv2` entries.
Each starts with `identity_sha256`, the SHA-256 digest of the auth identity key
(subject and account when available) from the login used for the successful
usage request. A retry uses its own login snapshot. The binding contains no
token, email or raw account identifier. Rotating tokens for the same identity
preserves cache hits. An unmatched active login uses a hash of its path for
the filename so token changes do not move the entry.

All reads, including async and stale fallback, require a matching binding.
Missing or mismatched bindings and older `.kv` files count as cache misses.
A login without a usable identity can return live usage but cannot read or
populate the cache. A cached async collection reports individual misses
without failing the command.

Each table row takes its percentages and reset times from the same live
response or eligible cache entry. A missing reset stays absent. Clearing the
cache during a poll cannot remove reset times from rows already fetched.
If a cache write fails, the command reports `cache-write-failed` on stderr
and returns the live result with the usual output format and exit status.

### diag rate-limits (command-level failure)

```json
{
  "schema_version": "codex-cli.diag.rate-limits.v1",
  "command": "diag rate-limits",
  "ok": false,
  "error": {
    "code": "invalid-arguments",
    "message": "--one-line is not compatible with --json",
    "details": {
      "flag": "--one-line"
    }
  }
}
```

### auth use (success)

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth use",
  "ok": true,
  "result": {
    "target": "alpha@example.com",
    "matched_secret": "alpha.json",
    "applied": true,
    "auth_file": "/home/user/.agents/auth.json"
  }
}
```

### auth login (success)

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth login",
  "ok": true,
  "result": {
    "method": "chatgpt-device-code",
    "provider": "chatgpt",
    "completed": true
  }
}
```

### auth use and auth login (failure: login not protected)

If the active login cannot be read or archived, both commands exit `1` and keep it. `auth login` reports the same code when it
cannot acquire a credential lock, and does not start the upstream program. For `auth use` a lock failure remains `apply-failed`.
Never retry automatically with `--discard-unsaved`: it gives up the refresh token.

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth use",
  "ok": false,
  "error": {
    "code": "login-protection-failed",
    "message": "codex-use: kept the current login: failed to archive the unsaved login in /home/user/.config/codex_secrets/recovery: Permission denied (os error 13). Fix the cause and run the command again, or pass --discard-unsaved to replace the login without a copy"
  }
}
```

### auth login method mapping (stable)

| CLI invocation | `result.method` | `result.provider` |
| --- | --- | --- |
| `auth login` | `chatgpt-browser` | `chatgpt` |
| `auth login --device-code` | `chatgpt-device-code` | `chatgpt` |
| `auth login --api-key` | `api-key` | `openai-api` |

### auth status (success: authenticated OAuth)

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth status",
  "ok": true,
  "result": {
    "auth_file": "$HOME/.agents/auth.json",
    "exists": true,
    "readable": true,
    "parse_ok": true,
    "authenticated": true,
    "prompt_segment_authenticated": true,
    "auth_kind": "chatgpt-oauth",
    "has_oauth_access_token": true,
    "has_oauth_refresh_token": true,
    "has_api_key": false,
    "last_refresh": "2025-01-20T12:34:56Z",
    "identity": "alpha@example.com",
    "matched_secret": "alpha.json",
    "match_mode": "exact",
    "reason": "ready"
  }
}
```

### prompt-segment status (success: ready)

```json
{
  "schema_version": "codex-cli.prompt-segment.v1",
  "command": "prompt-segment status",
  "ok": true,
  "result": {
    "enabled": true,
    "authenticated": true,
    "prompt_segment_authenticated": true,
    "auth_file": "$HOME/.agents/auth.json",
    "auth_reason": "ready",
    "cache_file": "$HOME/.config/zsh/cache/codex/prompt-segment-rate-limits/alpha.kv2",
    "cache_exists": true,
    "cache_stale": false,
    "would_render": true,
    "reason": "ready"
  }
}
```

### auth save (success)

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth save",
  "ok": true,
  "result": {
    "auth_file": "/home/user/.agents/auth.json",
    "target_file": "/home/user/.agents/secrets/team-alpha.json",
    "saved": true,
    "overwritten": false
  }
}
```

`result.overwritten` is `true` when `auth save` replaces an existing target file.

### auth save (overwrite confirmation required, failure)

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth save",
  "ok": false,
  "error": {
    "code": "overwrite-confirmation-required",
    "message": "codex-save: /home/user/.agents/secrets/team-alpha.json exists; rerun with --yes to overwrite",
    "details": {
      "target_file": "/home/user/.agents/secrets/team-alpha.json",
      "overwritten": false
    }
  }
}
```

### auth remove (success)

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth remove",
  "ok": true,
  "result": {
    "target_file": "/home/user/.agents/secrets/team-alpha.json",
    "removed": true
  }
}
```

Removal uses the [credential lock protocol](../../../nils-common/README.md#credential-locks). The default lock is
`<credential>.lock`. With `CODEX_AUTH_LOCK_DIR`, hash the absolute path bytes after canonicalizing only the parent
and use `<lowercase SHA-256 hex>.lock` in that directory. If the filesystem resolves a name whose spelling differs
from the directory entry, removal reports `remove-failed` before opening an override lock.

### auth remove (sole refresh token, failure)

Before confirmation, removal checks stored logins and the active auth file for another real refresh token with the same identity
and account. Access-only placeholders and provably older copies do not count. For removal, a missing or unparseable
`last_refresh` cannot prove a copy older. An unreadable target identity or malformed sibling also triggers this refusal.
The command exits `1` and keeps the file, even with `--yes`. Only `--force` overrides this check.
JSON mode still requires `--yes` to confirm removal.

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth remove",
  "ok": false,
  "error": {
    "code": "sole-refresh-token-refused",
    "message": "codex-remove: team-alpha.json may hold the only current refresh token for this identity; use --force to remove it",
    "details": {
      "target_file": "team-alpha.json",
      "removed": false
    }
  }
}
```

### auth remove (confirmation required, failure)

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth remove",
  "ok": false,
  "error": {
    "code": "usage-error",
    "message": "codex-remove: /home/user/.agents/secrets/team-alpha.json exists; rerun with --yes to remove",
    "details": {
      "target_file": "/home/user/.agents/secrets/team-alpha.json",
      "removed": false
    }
  }
}
```

### auth refresh (success)

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth refresh",
  "ok": true,
  "result": {
    "target_file": "alpha.json",
    "refreshed": true,
    "synced": true,
    "refreshed_at": "2026-02-11T03:20:11Z"
  }
}
```

### auth refresh (remote-authority success)

When `CODEX_AUTH_REMOTE_SSH` and `CODEX_AUTH_REMOTE_NAME` are configured, default
active-auth refresh delegates to `auth remote pull` internally and still emits
an `auth refresh` envelope.

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth refresh",
  "ok": true,
  "result": {
    "target_file": "$HOME/.agents/auth.json",
    "refreshed": true,
    "synced": false,
    "refreshed_at": "2026-02-11T03:20:11Z",
    "remote_sync": true,
    "remote_ssh": "host-a",
    "remote_name": "team"
  }
}
```

### auth auto-refresh (success with per-target outcomes)

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth auto-refresh",
  "ok": true,
  "result": {
    "enabled": true,
    "refreshed": 2,
    "skipped": 1,
    "failed": 1,
    "min_age_days": 5,
    "targets": [
      {
        "target_file": "alpha.json",
        "status": "refreshed"
      },
      {
        "target_file": "beta.json",
        "status": "failed",
        "reason": "token-endpoint-failed"
      }
    ]
  }
}
```

### auth current (failure: secret-not-matched)

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth current",
  "ok": false,
  "error": {
    "code": "secret-not-matched",
    "message": "/home/user/.agents/auth.json does not match any known secret",
    "details": {
      "auth_file": "/home/user/.agents/auth.json",
      "matched": false
    }
  }
}
```

### auth current (failure: secret-dir-not-found)

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth current",
  "ok": false,
  "error": {
    "code": "secret-dir-not-found",
    "message": "/home/user/.config/codex_secrets not found",
    "details": {
      "secret_dir": "/home/user/.config/codex_secrets"
    }
  }
}
```

### auth sync (success)

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth sync",
  "ok": true,
  "result": {
    "auth_file": "/home/user/.agents/auth.json",
    "synced": 1,
    "skipped": 3,
    "failed": 0,
    "updated_files": [
      "/home/user/.agents/secrets/alpha.json"
    ]
  }
}
```

### auth remote pull (success)

`auth remote pull` fetches the remote payload over SSH, strips any `refresh_token`
material, writes the sanitized payload to `CODEX_AUTH_FILE`, and emits only
metadata in the JSON envelope. Pull exports the remote authority's current
payload by default; callers must pass `--refresh` to ask the authority to
refresh before exporting. Each attempt passes `-o ControlPath=none` before the
SSH host so the export and any fallback each open a separate connection.

After SSH and any fallback finish, pull takes the [credential locks](../../../nils-common/README.md#credential-locks),
rechecks the active login and holds the locks through replacement and timestamp update. A lock error exits `1` with
`active-auth-write-failed`, `details.phase` set to `auth-file` and `details.auth_written` set to `false`.
Pull protects the outgoing login under those locks using the [unsaved login rule](../../README.md#unsaved-logins).
Configured refresh and automatic refresh use the same writer. A new archive appears in `result.archived_files`
and on stderr. Protection failure exits `1` with `login-protection-failed`, `details.phase=login-protection`
and `details.auth_written=false`. This also stops execution before a prompt runs. Only a failed timestamp update
after a successful replacement reports `details.auth_written=true`.

The remote payload supplies `last_refresh` unchanged. When absent, the writer removes the stale timestamp sidecar
and `auth refresh` omits `result.refreshed_at`. Local exchanges still report their actual time.

The authority refuses terminal output before refresh. It captures the access-only payload under the same locks as the
refresh and matching active sync, then releases them before writing stdout. If refresh ordering prevents that sync,
stderr reports the reason and the payload still succeeds. The active login and timestamp stay unchanged.

```json
{
  "schema_version": "codex-cli.auth.v1",
  "command": "auth remote pull",
  "ok": true,
  "result": {
    "ssh": "auth-host",
    "name": "team",
    "access_only": true,
    "write_active": true,
    "auth_file": "$HOME/.agents/auth.json",
    "has_oauth_access_token": true,
    "has_oauth_refresh_token": false
  }
}
```
