# agy-cli contract

`agy-cli` uses the `agy` 1.5.22 command surface for status, models and usage, and manages the live login for profiles. JSON is selected with
`--format json` and uses the workspace envelope with schema
`cli.agy-cli.<command>.v1`, where command is `auth.status`, `models`, or `usage`.

Authentication status includes `installed`, `version`, `logged_in`, `login_state`,
`email`, `provider` and `hint`; unknown values are null. A missing binary is a
successful status with `installed: false`. Login is inferred from the usage
command's success or its sign-in diagnostic; other failures are errors. An
exit-zero usage object with a non-null `error` field fails closed.

When logged in, `agy login --status` supplies the account: only its
`Signed in as <email> (<provider>).` line is read. Other output, such as a
glog-style `W<MMDD> ...` keyring warning, is ignored, and a missing line leaves
`email` and `provider` null. The token file is never opened.

`login_state` is `logged-in`, `logged-out` or `keychain-locked`. On macOS over
ssh the login Keychain is locked and agy reports signed out even for a signed-in
user, so a sign-in diagnostic on a Keychain host (`AGY_AUTH_KEYCHAIN=on|off`
overrides the macOS default) inside an ssh session (`SSH_CONNECTION` or
`SSH_TTY`) is `keychain-locked` with `logged_in` null. Without ssh on such a
host it is `logged-out` with a `hint`. The Linux signed-out text has not been
captured; any sign-in diagnostic is `logged-out`.

Model output contains `models` entries with `id` and `display_name` for
tab-separated lines and `unparsed_lines` for everything else. If no model line
can be parsed and unparsed lines exist, `models` is null. Any unparsed lines
produce a JSON warning. Usage includes
the shared rate-limit result with raw usage and normalized windows when label,
used percent and remaining percent are all present. Unknown summary values are
null; unrecognized provider fields remain in raw usage, with credential-named
fields redacted. Missing, malformed, or out-of-range windows are unknown, with
a JSON warning and an `unknown_windows` count (null when the list is missing).
Valid percentage values are rounded to integers. Reset timestamps accept RFC
3339 strings or epoch seconds.

Provider commands have a three-second deadline and a combined 64 KiB output
limit. The `upstream-timeout` and `output-too-large` codes identify those
bounds.

Exit codes: 0 success, 1 provider failure or logged out, 64 invalid arguments,
65 malformed provider output, 69 unavailable provider. JSON errors include
stable `error.code` values. Diagnostics do not copy provider error output. Only the
account commands below touch the live login; the upstream executable manages
its own credentials otherwise. Logged-in output examples are synthetic pending a real-shape capture.

Logged-in provider formats have not been captured from a real account. The
fixtures are synthetic; successful but unfamiliar formats may produce unknown
fields until that capture is available.

## Account profiles

The live login is one per HOME: the token file
`$HOME/.gemini/antigravity-cli/antigravity-oauth-token`, or on macOS the login
Keychain generic-password item with service `gemini`. `AGY_AUTH_KEYCHAIN=on|off`
overrides the macOS default and `AGY_AUTH_SECURITY_BIN` selects the `security`
tool. Secrets reach `security -i` on stdin as hex, never on argv. A locked
Keychain is reported as `keychain-locked`, never a crash.

Profiles are `<name>.json` files (mode 600) in `AGY_SECRET_DIR`, default
`~/.config/agy_secrets`; names follow the shared account-nickname rule. A
profile wraps the login bytes with the account email recorded at save time.
JSON output uses schema `agy-cli.auth.v1` and the codex-cli result shapes:

- `auth save <name> [--yes]` stores the live login; an existing profile needs `--yes`.
- `auth use <name|name.json|email|local-part>` first writes a refreshed live
  login back to its profile, keeps the previous login as
  `.previous-login.json`, installs the profile and verifies it, restoring the
  previous login on failure. A profile saved with a different storage (file
  versus Keychain) is refused.
- `auth remove <name> [--yes]` deletes a profile; non-interactive use needs `--yes`.
- `auth current` reports the matching profile: `exact` for identical bytes, `identity` when agy refreshed the login and the email matches.

Exit codes: 0 success, 1 runtime error, 2 ambiguous or unmatched, 64 invalid name
or missing removal confirmation.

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

The Keychain item layout and the usage output shape are unverified against a
real account; a real-host check is pending.
