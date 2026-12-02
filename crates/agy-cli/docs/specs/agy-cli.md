# agy-cli contract

`agy-cli` uses the `agy` 1.5.22 read-only command surface. JSON is selected with
`--format json` and uses the workspace envelope with schema
`cli.agy-cli.<command>.v1`, where command is `auth.status`, `models`, or `usage`.

Authentication status includes `installed`, `version`, `logged_in`, and `email`;
unknown values are null. A missing binary is a successful status with
`installed: false`. Login is inferred from the usage command's success or its
sign-in diagnostic; other failures are errors. Email is included only when
supplied as a top-level usage field.

Model output contains `models` entries with `id` and `display_name` for
tab-separated lines and `unparsed_lines` for everything else. Usage includes
the shared rate-limit result with raw usage and normalized windows when label,
used percent and remaining percent are all present. Unknown summary values are
null; unrecognized provider fields remain in raw usage, with credential-named
fields redacted. Reset timestamps accept RFC 3339 strings or epoch seconds.

Exit codes: 0 success, 1 provider failure or logged out, 64 invalid arguments,
65 malformed provider output, 69 unavailable provider. JSON errors include
stable `error.code` values. Diagnostics do not copy provider error output. The
wrapper does not open token files; the upstream executable manages its own
credentials. Logged-in output examples are synthetic pending a real-shape capture.
