# agy-cli contract

`agy-cli` uses the `agy` 1.5.22 read-only command surface. JSON is selected with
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
stable `error.code` values. Diagnostics do not copy provider error output. The
wrapper does not open token files; the upstream executable manages its own
credentials. Logged-in output examples are synthetic pending a real-shape capture.

Logged-in provider formats have not been captured from a real account. The
fixtures are synthetic; successful but unfamiliar formats may produce unknown
fields until that capture is available.
