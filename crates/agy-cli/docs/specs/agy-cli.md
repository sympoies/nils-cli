# agy-cli contract

`agy-cli` uses the `agy` 1.5.22 command surface for status, models and usage, and manages the live login for profiles. JSON is selected with
`--format json` and uses the workspace envelope with schema
`cli.agy-cli.<command>.v1`, where command is `auth.status`, `models`, or `usage`; `diag rate-limits --all` uses its own collection schema below.

Authentication status includes `installed`, `version`, `logged_in`, `login_state`,
`email` and `provider`; unknown values are null. A missing binary is a
successful status with `installed: false`. Login is inferred from the usage
command's success or its sign-in diagnostic; other failures are errors. An
exit-zero usage object with a non-null `error` field fails closed.

When logged in, `agy login --status` supplies the account: only its
`Signed in as <email> (<provider>).` line is read. Other output, such as a
glog-style `W<MMDD> ...` keyring warning, is ignored, and a missing line leaves
`email` and `provider` null. When forced storage would probe the wrong login,
Linux status runs the provider on a private temporary copy of the selected
login. A missing login gets an empty temporary home.

`login_state` is `logged-in` or `logged-out`. The Linux signed-out text has not
been captured; any sign-in diagnostic is `logged-out`.

Model output contains `models` entries with `id` and `display_name` for
tab-separated lines and `unparsed_lines` for everything else. If no model line
can be parsed and unparsed lines exist, `models` is null. Any unparsed lines
produce a JSON warning.

Usage normalizes tab-separated `response` rows into `Weekly` and `5h` windows.
Each window identifies its model group in `model` and reports the remaining
percentage and its complement. Empty reset columns leave the reset time
unknown. Structured `windows` supply a label, used and remaining percentages,
and an optional RFC 3339 or epoch reset time. Percentages round to integers.
The summary uses the first reported group with valid windows. Other groups
remain in `windows`. The raw usage object retains unrecognized fields.
Usage output replaces credential fields, credential arrays and strings inside
`tokens` objects with `[REDACTED]`. Numeric token counts remain visible.
Redaction also covers bearer tokens, credential parameters and URL userinfo
embedded in strings, including window and summary labels.

A five-hour row with `disabled` counts as recognized only when the same model
group reports exactly zero weekly quota before rounding. Row order does not
matter. Only the numeric weekly window appears in `windows` for this pair.
Without that match the disabled row counts toward `unknown_windows`.

Partially recognized usage includes a warning and an `unknown_windows` count.
If no window can be parsed, usage returns `invalid-output` (exit 65).

Provider commands have a three-second deadline and a combined 64 KiB output
limit. A usage read asks the provider over the network, so it has 20 seconds.
The `upstream-timeout` and `output-too-large` codes identify those bounds.

Exit codes: 0 success, 1 provider failure or logged out, 64 invalid arguments,
65 malformed provider output, 69 unavailable provider. JSON errors include
stable `error.code` values. Diagnostics do not copy provider error output. The upstream
executable manages its own credentials outside status and account operations. Logged-in output
examples are synthetic pending a real-shape capture.

Logged-in provider formats have not been captured from a real account. The
fixtures are synthetic; successful but unfamiliar formats may produce unknown
fields until that capture is available.

## Account profiles

Linux agy 1.6.4 and 1.6.5 select one file in `$HOME/.gemini/antigravity-cli/`.
An applicable marker selects `antigravity-oauth-token-unified`. Its absence
selects `antigravity-oauth-token`, even when both files exist.

- Interactive `auth status`, `auth save` and `auth current` follow the caller.
  A local shell uses `$HOME/.gemini/antigravity-unified-session`. A nonempty
  `SSH_CONNECTION`, `SSH_CLIENT` or `SSH_TTY`, or forced file storage, selects
  the inner `antigravity-oauth-token-unified-session` marker instead.
  `AGY_UNIFIED_LOGIN=false` selects the original file in either environment.
  Disagreeing markers produce a warning on stderr. Identity checks for save
  and current use a temporary copy of the selected login.
- Managed operations including renewal, export and install use the inner
  marker. Linux provider children run with forced file storage and without
  `AGY_UNIFIED_LOGIN`, including when invoked over SSH.
- On macOS agy-cli retains forced file storage and the inner marker.
  `AGY_UNIFIED_LOGIN=false` still prevents unified installation there.

The provider field `unified` does not select a file. Reading, saving or
exporting a login with a missing
selected file and another layout on disk yields `unsupported-login-format`.
An empty store yields `login-not-found`. When the selected file is missing,
`auth use` and `auth remote pull --write-active` can install a replacement
in either known layout. Unknown layout tags are rejected.

On Linux, the destination may already hold the caller's login while managed
sessions select the other file. Before replacing that login, both commands
require a matching saved profile, even if the managed file is missing. The
profile must match the layout and either the bytes or the provider-confirmed
identity. If the caller's login can renew, the saved copy must also renew.
Otherwise the command exits 1 with `unsaved-caller-login`, leaving logins,
markers, profiles and the restore copy unchanged. Run `agy-cli auth save <name>`
in the same shell, then retry.

Every agy-cli provider invocation sets `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`.
Isolated homes use the saved layout. The marker rule was verified with synthetic logins. Marker creation
uses an empty private file. Its sign-in contents and the unified payload shape
still need a provider sign-in check.

Profiles are `<name>.json` files (mode 600) in `AGY_SECRET_DIR`, default
`~/.config/agy_secrets`; names follow the shared account-nickname rule. A
profile (schema `agy-cli.profile.v2`) wraps the login bytes with the account email recorded at save time.
A unified profile adds `"login_format": "unified"` alongside the opaque payload.
An untagged v2 profile represents the original agy layout. Saving or renewing a
unified profile leaves original profiles intact, even with matching identities.
JSON output uses schema `agy-cli.auth.v1` and the codex-cli result shapes:

- `auth save <name> [--yes]` stores the live login. Overwriting an existing
  profile requires confirmation. An access-only login cannot replace a renewable
  one even with `--yes` and returns `renewable-profile-protected`.
- `auth use <name|name.json|email|local-part>` writes a renewed live login
  back to its matching profile. If the live login is access-only and its saved
  profile can renew, the saved file stays byte-for-byte intact.
  The switch keeps the previous managed login as `.previous-login.json` and
  replaces the target file atomically. Linux switches and installs write
  the destination, update the parent marker, then commit managed selection
  with the inner marker. A local shell can see the new login before SSH and
  managed processes do. Each sees a complete file when switching layouts.
  Rerunning the operation completes any pending marker change.
  A v1 profile may contain a Keychain login and returns `profile-outdated`.
  Sign in with file storage forced and run `auth save` again.
- `auth remove <name> [--yes]` deletes a profile; non-interactive use needs `--yes`.
- `auth current` matches within the selected layout: `exact` for identical bytes, `identity` when agy refreshed the login and the email matches.

On an access-only host, `auth current`, `prompt-segment` and the live row of
`diag rate-limits --all` can also show a nickname from a named pull under
`AGY_SECRET_DIR/<name>`. Saved profiles take priority over every named copy.
Within the selected layout, identical saved bytes win first, then a saved
account with the same email. Display lookup uses the live `id_token_email`
when available. Otherwise, if saved files exist and none matches exactly,
`auth current`, prompt refresh and diagnostics check provider status.
Saved files include symbolic links to regular files. Directories and dangling
links are skipped.

Only when no saved profile matches does the CLI look for a named copy.
Among valid, unexpired named copies in the same layout, identical bytes win
over a case-insensitive `id_token_email` match. Ties use the first nickname
in lexical order.
`auth current` reports the directory name in `matched_secret` for a named
pull and the file name for a saved profile. Named copies only supply a
display name. They cannot authorize a login switch, receive a write-back or
add a diagnostics probe.

Preserving a renewable profile during a replica switch needs no manual save.
If `auth use` cannot match or update the previous managed profile, it warns on stderr
and completes the switch. If the provider cannot confirm the identity after
renewal, save the renewed login before switching away. The overwrite hint
appears only for a login that can renew.

Exit codes: 0 success, 1 runtime error, 2 ambiguous or unmatched, 64 invalid name
or missing removal confirmation.

## Rate limits for every profile

`diag rate-limits --all [--format text|json]` reads usage for each saved
profile and, when it matches no profile, the live login. It emits a collection
(schema `agy-cli.diag.rate-limits.v1`, `command: "diag rate-limits"`, `mode:
"all"`, the shared rate-limit result shape without `raw_usage`), profiles
sorted by name, then the live login last. `name` is the profile nickname (the
`auth use` key) and `target_file` its bare file name, empty for the live login.
The profile that `auth current` matches carries `current: true`; the key is
absent on the others.

An unmatched live login is `active` (`active-login`,
`active-login-2`, ... when a profile uses the name); with no saved profiles the
only result is the live login. Each result succeeds or fails on its own: a
failure is `ok: false` with agy-cli's fixed `error` code and message and a
`reason_code` (`logged-out` is `auth_required`, `upstream-timeout` is `timeout`,
anything else `service_unavailable`). Exit 0 when every result is ok, else 1.

At most 16 `agy` processes run at once. All reads of one command share the 20
second usage deadline, so the command ends within the 30 seconds that
`agent-session` waits for it. A read that has no time left is `upstream-timeout`.

The command never writes the live login, a profile or `.previous-login.json`.
A profile that is not the live login is read through a private `0700`
`.usage-*` directory inside `AGY_SECRET_DIR` that holds a `0600` copy of its
login as the agy HOME; it is removed before the command returns. The live
login runs against the real HOME, so agy may refresh it as `usage` does.
Output carries no token, email or path.

## Prompt segment

`prompt-segment` prints `<profile> 5h:<n>% W:<n>% <reset>` for the active
login from a cache under `$ZSH_CACHE_DIR/agy/prompt-segment-rate-limits/`,
refreshing in the background when it is missing or older than the TTL (stale
lines carry a suffix). Options: `--no-5h`, `--ttl`, `--time-format`,
`--show-timezone`, `--refresh`, `--is-enabled`, and the `check` and
`status [--format json]` subcommands (schema `agy-cli.prompt-segment.v1`).
Environment: `AGY_PROMPT_SEGMENT_ENABLED`, `_TTL`, `_STALE_SUFFIX`,
`_NAME_SOURCE` (`secret` or `email`), `_SHOW_FULL_EMAIL_ENABLED`,
`_SHOW_5H_ENABLED`, `_COLOR_ENABLED`, `_ZSH_ESCAPE_ENABLED`,
`_REFRESH_MIN_SECONDS`, `_LOCK_STALE_SECONDS`. The weekly window is the usage
window of 10080 minutes (or labelled weekly); another window is shown as the
short window.

Rendering a cached line starts no provider process. A saved profile wins
over a named copy while its bytes or account identity still match the live
login. When the provider confirmed the identity at refresh, the cache for
that login holds a fingerprint of the email. The prompt rechecks saved
profiles against it before considering a named copy. A named copy can
supply a nickname only for the `secret` name source.

### Moving a saved profile

A saved profile contains renewable credentials. For a one-time move, stop
renewal at the source, transfer the complete saved file through a private
channel and install it under a new name with mode 600 in the destination
profile directory. Select it with `auth use` and verify `auth current`.
After the first renewal, verify the refreshed profile before switching back.
When identity reporting is unavailable, explicitly save the renewed login
under its imported name before switching. Keep one renewal authority.
Use access-only pull for replicas.

## Named profiles

Use the exact saved nickname without the file suffix. Email and partial matches
are unavailable. None of these commands switch the active account.

- `auth remote export --name NAME --access-only --margin SECONDS` emits the
  access-only payload described below with a top-level `name`. Only pipe this
  output into a trusted transport. When renewal is due, the authority runs
  usage in a private temporary HOME while holding the same profile directory
  lock as save, use and remove. It replaces the profile only after successful
  renewal with matching identity and sufficient validity. A terminal stdout is
  refused as described under Remote login before this renewal starts, so a
  refused export never replaces the profile.
- `auth remote pull --ssh HOST --name NAME --access-only --into DIR --format json`
  checks the returned nickname and expiry, filters the payload and installs
  the login in an isolated HOME at `DIR/NAME`. Use a private directory.
  The `agy-cli.auth.v1` result adds `name` to the live pull fields below.
  `has_refresh_token` describes the installed file. Named pulls exclude
  `--write-active`.
- `diag rate-limits --name NAME --format json` runs usage on an access-only
  temporary copy without renewing. The `agy-cli.diag.named-rate-limits.v1`
  envelope reports `result.name` and `result.exhausted`. Missing, expired or
  incomplete data fails the check, even if a different group is exhausted.
  With complete data, any zero window sets `result.exhausted` to `true`.
  This includes a zero weekly limit paired with a `disabled` five-hour row
  in the same group. Dispatch only on success with the requested name and
  an explicit false result.

## Remote login

One host is the refresh authority. Replicas receive an access-only copy.
Unified exports carry `"login_format": "unified"` as transport metadata.
Imports validate the tag and remove it before installing provider bytes.
The receiver creates its own private marker. Upgrade the receiving CLI before
transferring unified profiles.

- `auth remote export --access-only` prints one JSON line built from the live
  login with an allowlist of scalar fields: `token.access_token`,
  `token.token_type`, `token.expiry`, `token.expires_in`, `auth_method` and
  `id_token_email`. The Boolean `unified` is preserved when present. Both
  layouts accept an absolute expiry without `expires_in`. A field of another type,
  `token.refresh_token` and every
  other field are dropped, and the expiry is re-emitted from its parsed RFC 3339
  form. Without `--access-only` it exits 64; a missing login, invalid JSON or no
  access token with a valid expiry exits 1. A terminal stdout exits 64 with the
  refusal and `--allow-tty` on stderr and prints no payload on either stream,
  before any refresh runs; `--allow-tty` prints it anyway. The SSH transport
  always pipes stdout, so pull never meets the refusal.

  agy refreshes its login only when it runs, so an idle authority holds an
  expired token: when the token expires within `--margin` seconds (default
  240), export first runs `agy usage --json` (30 second deadline) to refresh
  it. A change to the login layout or identity during renewal aborts the export.
  If the token is still expiring it exits 1 without output ("authority
  login expired or expiring; sign in with agy on the authority host"). agy
  access tokens last about an hour, so replicas pull again before expiry.

  agy renews its login only when fewer than about 300 seconds remain. The
  default margin stays below that window so export runs agy only when agy can
  renew; a larger `--margin` makes export fail for a token that is still valid
  but not yet renewable. `auth remote pull` uses the default.
- `auth remote pull --ssh <host> --access-only --write-active [--format json]`
  runs `ssh -o ControlPath=none <host> agy-cli auth remote export --access-only`.
  The shared transport opens a separate connection for each live or named export.
  Pull re-applies the allowlist, requires an access token with a
  valid expiry and installs the result as the live login (mode 600
  in a mode 700 directory) using the same selection commit as `auth use`.
  Pull checks both layout and bytes under the writer lock after the fetch.
  A change yields `login-changed-during-pull`. External provider writes outside
  the lock can still race the final replace.
  Missing flags and an
  invalid host exit 64. The result (`agy-cli.auth.v1`) has `ssh`, `auth_file`,
  `expires_at` and `has_refresh_token` (always false). No token value is printed.

The token file layout is taken from the authority host's key names; the usage
output shape is unverified against a real account.
