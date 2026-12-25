# Serve provider usage and resets v1

Part of [Serve API v1](serve-api-v1.md). Its scope and shared rules also apply here.

## Provider operations

### Provider usage and resets

`GET /usage/v1`, `POST /codex/reset/v1`, and `POST /claude/reset/v1` serve
provider usage, the earned Codex rate-limit reset, and the Claude limit
resets from the `codex-cli`, `claude-cli`, and (usage only) `agy-cli` provider CLIs on `PATH`, so a
console edge needs no separate host helper. All three require the server bearer, like every other authenticated route. Their response shapes
match what a console edge already parses from the helpers they replace; the
synthetic fixtures under `tests/fixtures/usage-v1/` pin that projection.

**Usage.** The optional `providers` query parameter selects a comma-separated subset of
`codex,claude,agy`, for example `?providers=codex&refresh=1`. Only selected slots are
read and refreshed. Without it, `codex` and `claude` are returned in the usual order; `agy` is
returned only when selected, so the default response and its provider calls are unchanged.
Empty or unknown names return `400 invalid-query` with the allowed values.

`GET /usage/v1` returns the ordinary serve envelope with
`data.machine` and `data.usage`:

```json
{
  "schema_version": "agent-session.provider-usage.v1",
  "providers": [
    {
      "provider": "codex",
      "account": "alpha",
      "label": "Codex",
      "ok": true,
      "stale": false,
      "plan": "team",
      "windows": [
        { "key": "5h", "label": "5h", "used_percent": 6, "window_minutes": 300, "resets_at": 1790003600 }
      ],
      "updated_at": 1790000000,
      "note": null,
      "error": null,
      "reason_code": null,
      "reset_credits": { "available_count": 2 }
    }
  ]
}
```

- Codex contributes one entry per account from `codex-cli diag rate-limits --all --format json
  --no-refresh-auth`, in the helper's order. `account` is the profile nickname. `plan` retains a
  non-empty token of at most 64 ASCII letters, digits, dots, underscores, or hyphens, preferring
  `raw_usage.plan_type` and otherwise using the matching account's public broker plan when available.
  This optional enrichment waits at most one second; a broker failure or timeout leaves completed usage
  available with missing plans unknown. `reset_credits` contains a non-negative integer count; absence
  means unknown, not zero. Set `AGENT_SESSION_CODEX_USAGE_ONLY=1` on the daemon to pass `--usage-only`
  for `GET /usage/v1` refreshes. In this mode credits are `{"status":"not_queried"}` with no count.
  The reset endpoint continues to use a full refresh for its response.

  Window labels must be `Weekly` or a provider duration such as `5h`, from which `key` and
  `window_minutes` are derived. An account the helper reports as failed is `ok: false` with a fixed
  `error` text and its `reason_code` (`unknown` when unclassified). Account results are preserved even if
  the aggregate helper `ok` is false or its exit status is nonzero; each failure affects only that
  account. A valid all-failed account list also stays per-account. That run also refreshes the shared
  rate-limit cache that `codex-cli account select` reads, so an account selection within the cache TTL
  does no provider fetch.
- Claude contributes one entry per valid profile nickname from `claude-cli diag rate-limits --async
  --format json --jobs 16`. The bounded parallel run disables cache fallback on profile failures so an
  old healthy cache cannot mask the failed account's reason. A successful network result is a fresh `ok:
  true` entry with that nickname in `account`. The active Claude Code login is also included when its
  access token is not already represented by a saved profile. It uses `account: "active"` unless that
  nickname is already used by a profile, in which case it uses an unused `active-login` nickname; an
  optional helper-supplied plan is retained only when it is a bounded token.

  A profile-level failure is an `ok: false`, `stale: true` entry with the account nickname, a fixed
  `error` and `note`, and its classified `reason_code`; an unclassified profile failure uses `unknown`. A
  `rate_limited` failure also carries `backoff_until`, the account's shared provider cooldown deadline in
  Unix seconds from the helper's `backoff_until`; the field is omitted without an active deadline. A
  successful result without windows remains `ok: true` and stale with a fixed `note`. A successful
  no-window result may use the helper's cached fallback; these cached results are stale and their windows
  are hidden because the helper does not expose the cache timestamp.

  When the helper's result has a `limit_resets` object, the entry carries the status of the two Claude
  limit-reset programs. Without one, all three fields below are omitted.

  - `limit_resets`: `juniper_tide` and `cedar_ember`, each an object or `null`. A missing or malformed
    program is `null` and does not change the other program, the windows, or `ok`.
    - `juniper_tide`: `available`, `ineligible_reason`, `resets_per_week`, `next_available_at`, and
      `weekly_resets_at`.
    - `cedar_ember`: `available`, `ineligible_reason`, `grants`, `cooldown_until`, and `weekly_resets_at`.
      Each of at most 16 grants has only `label`, `resets_total`, `resets_left`, `starts_at`, `ends_at`,
      `clears`, and `usable_now`. `ends_at` is the grant's expiry. A grant without a readable `resets_left`
      is dropped. Grant ids and `next_grant_id` never cross this boundary.
    - Times are Unix seconds. A value the helper did not report, or that is not readable, is `null`. An
      `ineligible_reason` that is not a bounded lowercase token becomes `unknown`.
  - `limit_resets_stale: true` and `limit_resets_checked_at` (Unix seconds, or `null` when unknown) appear
    together when the block is older than the entry's own read: the snapshot is served as last-good data, the
    helper reused an earlier provider response, or the account's refresh failed. Otherwise both are omitted.

  The block has its own age, so it stays, marked stale, when the windows beside it are hidden. An account
  whose refresh fails keeps the block of the previous snapshot, marked stale, while the provider read that
  supplied it is less than 600 seconds old at that refresh.
- Agy contributes one entry per saved profile from `agy-cli diag rate-limits --all --format json`
  (schema `agy-cli.diag.rate-limits.v1`, `command: "diag rate-limits"`, `mode: "all"`) when selected with
  `?providers=agy`, with the same entry and window shape and `label: "Agy"`, `reset_credits: null`.
  `account` is the profile nickname, which is also the value `agy-cli auth use <nickname>` accepts; it
  carries no token or email. Only valid nicknames are kept, at most 64. The entry for the profile that
  `agy-cli auth current` reports has `current: true`; the field is omitted on every other entry (and on
  every Codex and Claude entry), never `false`. A live login that matches no saved profile adds one more
  entry, `account: "active"` (`active-login`, then `active-login-2`, and so on, when a profile already
  uses the nickname), and no entry is `current`. With no saved profiles the slot is that single `active`
  entry.

  Window labels follow the Codex grammar (`Weekly` or a duration such as `5h`); `key`, `label`,
  and `window_minutes` derive from it and `resets_at` comes from the CLI. Other labels are dropped, so
  raw agy text never reaches a response. AI credits are never read, projected, or enabled, and reading
  usage starts no paid request.

  Each agy window may also carry two optional string fields, `group` and `group_label`, naming the
  quota group the window belongs to; both fields are present or both are absent. The two agy quota
  groups map exactly: the provider's `Gemini Models` group is `group: "gemini"` with
  `group_label: "Gemini"`, and `Claude and GPT models` is `group: "claude_gpt"` with
  `group_label: "Claude and GPT"`. Any other non-empty group is `group: "other"` with
  `group_label: "Other"` and never merges into a known group; `other` can hold more than one unknown
  group, so `key` can repeat inside it. `key` also repeats across groups: a client identifies a
  window by `group` and `key` together. Windows without a group omit both fields, as do all Codex and
  Claude windows. Raw provider group text never reaches a response. An entry's windows are ordered by
  group — `gemini`, `claude_gpt`, `other`, then windows without a group — and that order is applied
  before the window list is capped, so an unknown group cannot push out a known one.
- An agy failure is an explicit unknown state, never an empty window list that reads as 0
  percent. It is per profile: `ok: false`, `stale: true`, `windows: []`, `updated_at: null`, with a fixed
  `error` and `note` and one of these `reason_code` values, chosen from the profile's agy-cli error code:
  `auth_required` ("Sign in to Agy to view usage.", `logged-out`),
  `service_unavailable` ("Agy is not installed." for `not-installed`; otherwise "Agy usage is
  unavailable right now."), or `timeout` (`upstream-timeout`).

  One failing profile never hides or changes
  another profile's entry. As an exception, when the document holds exactly one result and it failed with
  a code other than `logged-out` or `not-installed`, the whole slot is a failed refresh (`account: null`,
  last good snapshot kept, as in the next item). `account` is also null when `agy-cli` failed to run, timed
  out, or returned an unusable document (a read error). A successful read with no usable windows is `ok:
  true`, `stale: true` with the note "Agy usage returned no windows.".

  The slot uses the same caching as
  Codex. The synthetic `agy-usage-*.json` CLI outputs and `edge-usage-agy*.json` projections under
  `tests/fixtures/usage-v1/` pin the success, multi-profile, `current`, unmatched-login, and unknown
  shapes. `agent-session` and `agy-cli` ship in the same release; an older `agy-cli` without `diag`
  reads as a read error.
- A helper can fail to run, time out after 30 seconds, or return an unusable
  document. If the provider has no earlier success, or its last success is
  600 seconds old or more, it is then reported as one entry with
  `account: null`, `stale: true`, and a `reason_code` of `service_unavailable`,
  `timeout`, or the helper's own classified reason. That entry replaces any
  per-account entries because the helper did not provide a usable account
  inventory. Codex and Claude mark it `ok: false` and include a fixed `error`.
- `reason_code` is always `null` or one of `auth_required`, `auth_expired`,
  `billing_past_due`, `subscription_inactive`, `organization_disabled`,
  `permission_denied`, `rate_limited`, `service_unavailable`, `timeout`, or
  `unknown`. `note` and `error` are fixed daemon-owned strings; helper
  messages never pass through. Output never carries credentials, provider
  account ids, emails, file paths, or raw provider responses.

**Caching.** Each provider has a stale-while-refresh cache. A completed snapshot is fresh for 60 seconds
(`AGENT_SESSION_USAGE_V1_REFRESH_SECONDS`, 1 to 300). The first read after that starts one background
refresh and immediately gets the last completed snapshot, with every `ok` entry marked `stale: true` and
a refreshing note. At most one refresh per provider runs at a time. A failed refresh keeps serving that
snapshot with a backoff note and retries after one more interval. Windows are hidden (and the entry
marked stale) once their `updated_at` is 600 seconds old or more than 5 seconds in the future, so a
persistent outage never pins old numbers.

`?refresh=1` marks the current snapshot stale and waits up to 7 seconds for a refresh. For Codex, a refresh
that starts after the request runs: if one is already running, one more starts when it finishes, so a
forced read never returns numbers from before the request. For Claude, concurrent readers share one
refresh: a forced read joins a running refresh instead of queueing another. No Claude read, forced or
not, starts a refresh before the retry interval after an unavailable helper has passed or while every
account in the snapshot is inside its `backoff_until` cooldown; it is served the last snapshot instead.
A cold daemon waits the same bound for its first result. Any other query is `400 invalid-query`.

**Codex reset.** `POST /codex/reset/v1` takes exactly
`{"account": "<nickname>", "idempotency_key": "<uuid>"}` and consumes at most
one earned reset through
`codex-cli account reset-rate-limits --yes --idempotency-key <uuid> --format json <nickname>.json`.

- `AGENT_SESSION_CODEX_RESET_ACCOUNTS` is the allowlist of nicknames,
  separated by spaces or commas. Unset or empty disables the route with
  `503 codex-reset-not-configured`; an unlisted account is
  `403 codex-reset-account-not-allowed`.
- The idempotency key must be a canonical lowercase UUID. The provider
  receives it as the redemption id, so a repeated key never consumes a second
  credit. The daemon serializes resets and replays a recorded outcome for the
  same key and account for 24 hours (`replayed: true`, no second CLI run); the
  same key for another account is `409 idempotency-key-reused`. A reset keeps
  running and is recorded even when its caller disconnects, so a retry with
  the same key replays it. Recording a reset also marks the Codex snapshot
  stale and starts a refresh, so neither a replay nor a later read serves
  pre-reset numbers as fresh. A failed run is not recorded, so the caller retries
  with the same key.
- A malformed body is `422 invalid-request`. CLI failures are
  `502 codex-reset-failed`, `502 codex-reset-invalid-response`,
  `502 codex-reset-unavailable`, or `504 codex-reset-timeout` (30 seconds, an
  unknown result to retry with the same key). Errors use the ordinary serve
  error envelope and carry no helper output.

Success is not wrapped in the serve envelope. Like the federated mailbox
routes, it returns a raw versioned document whose `schema_version` is the one
the console reset client checks:

```json
{
  "schema_version": "agent-console.codex-rate-limit-reset.v1",
  "outcome": "reset",
  "windows_reset": 2,
  "replayed": false,
  "machine": "workstation",
  "usage": { "schema_version": "agent-session.provider-usage.v1", "providers": [] }
}
```

`outcome` is `reset`, `nothing_to_reset`, `no_credit`, or `already_redeemed`,
and `windows_reset` is present only when the CLI reports it. `usage` is the
`GET /usage/v1` snapshot after a forced Codex refresh. The response waits for
that refresh only until 6 seconds after the request arrived, so a client with
an 8-second timeout still receives the outcome. A slower refresh leaves the
Codex entries `stale: true` with the refreshing note. A replay returns the
cached snapshot instead.

**Claude reset.** `POST /claude/reset/v1` takes exactly
`{"account": "<nickname>", "program": "juniper_tide" | "cedar_ember", "idempotency_key": "<uuid>"}`
and redeems at most one Claude limit reset through
`claude-cli auth reset-rate-limits --yes --program <program> --request-id <uuid> --format json <nickname>`.
`juniper_tide` is the weekly reset of the 5-hour session limit and
`cedar_ember` the next granted reset; `claude-cli` picks the grant on the
host, so grant ids never cross this boundary.

- `AGENT_SESSION_CLAUDE_RESET_ACCOUNTS` is the allowlist of stored
  `claude-cli` profile nicknames, separated by spaces or commas. Unset or
  empty disables the route with `503 claude-reset-not-configured`; an unlisted
  account is `403 claude-reset-account-not-allowed`.
- Replay works as for Codex, in a separate 24-hour record: the same key for
  the same account and program replays the recorded outcome
  (`replayed: true`, no second CLI run), and the same key for another account
  or program is `409 idempotency-key-reused`. The key is also the
  `cedar_ember` request id the provider receives. A reset keeps running and
  is recorded when its caller disconnects; a failed run is not recorded.
  Recording a reset marks the Claude usage snapshot stale and starts a
  refresh, without waiting for it.
- A malformed body is `422 invalid-request`. CLI failures are `502 claude-reset-failed`, `502
  claude-reset-invalid-response`, `502 claude-reset-unavailable`, or `504 claude-reset-timeout` (35
  seconds, an unknown result to retry with the same key). serve runs the CLI with
  `CLAUDE_PROMPT_SEGMENT_MAX_TIME_SECONDS=5` and `CLAUDE_RATE_LIMITS_RESET_MAX_TIME_SECONDS=25`,
  overriding its own environment, so the CLI finishes its status read and POST before that deadline.
  `claude-reset-failed` adds `error.details` when the CLI reported one of its documented error codes:
  `{"cli_code": "<code>", "reason_code": "<reason>" | null, "retryable": <bool>}`.

  `cli_code` is one of `claude-auth-required`, `provider-unavailable`, `provider-rejected`,
  `invalid-provider-response`, `profile-not-found`, `profile-invalid`, `organization-unknown`,
  `endpoint-invalid`, `invalid-profile-name`, `confirmation-required`, `request-id-required`, or
  `invalid-request-id`; `reason_code` uses the usage reason vocabulary; and `retryable` is true only for
  `provider-unavailable`. Helper messages never pass through.

Success is a raw versioned document:

```json
{
  "schema_version": "agent-console.claude-limit-reset.v1",
  "program": "cedar_ember",
  "outcome": "reset",
  "posted": true,
  "reason": null,
  "resets_left": 1,
  "next_available_at": null,
  "cooldown_until": null,
  "weekly_resets_at": 1791334800,
  "replayed": false,
  "machine": "workstation"
}
```

`outcome` is `reset`, `already_used`, `not_limited`, `cooldown`,
`ineligible`, or `unavailable`. `posted` is `false` when `claude-cli` found
the program unavailable and sent nothing. `reason` is `null` or a bounded
lowercase token, `resets_left` a non-negative integer or `null`, and the
three timestamps epoch seconds or `null`. Every field is always present. The
daemon accepts only a CLI result whose envelope, program, outcome, and field
types match; anything else is `claude-reset-invalid-response`.
