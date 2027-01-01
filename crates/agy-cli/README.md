# agy-cli

A companion to the Antigravity CLI: read-only status, models and usage, plus
account profiles and a prompt segment with the same contract as `codex-cli`.
Install `agy` separately and sign in using its own interface. `AGY_CLI_BIN`
selects the executable; it defaults to `agy` on `PATH`.

- `agy-cli auth status [--format text|json]` reports installation, version, login state and the account email.
- `agy-cli auth save|use|remove|current <name>` manages saved logins in
  `AGY_SECRET_DIR` (default `~/.config/agy_secrets`, mode 600). `use` installs a
  profile atomically and keeps the previous managed login restorable.
- `agy-cli auth remote export --access-only` prints the live login without its
  refresh token for SSH transport. `agy-cli auth remote pull --ssh <host>
  --access-only --write-active [--format json]` fetches that from the refresh
  authority and installs it atomically (mode 600) as the live login, so the
  installed login cannot renew itself. Export
  first refreshes an expiring token by running agy on the authority, and
  refuses to hand out a stale one; pull again before the hour-long token expires.
- A terminal stdout is refused for the export payload because it carries a live
  access token: nothing prints on either stream, the command exits `64`, and
  stderr names the refusal and `--allow-tty`. The refusal precedes the refresh,
  so a refused export renews and writes nothing. Redirect stdout to a file or
  pipe it, or pass `--allow-tty` when the operator really means the terminal.
  `auth remote pull` runs the export over SSH with a piped stdout, so it is
  unaffected.
- `agy-cli auth remote pull --ssh HOST --name NAME --access-only --into DIR --format json`
  installs an isolated login under `DIR/NAME`. The authority exports the exact
  saved nickname. Both live logins remain unchanged.
- Both forms of `auth remote pull` pass `-o ControlPath=none` to SSH. Each export
  opens its own connection and still uses the configured host alias, keys and port.
- `agy-cli diag rate-limits --name NAME --format json` checks exhaustion using
  an access-only copy of a saved profile. Refuse dispatch if the check fails.
- `agy-cli prompt-segment [status|check]` prints one cached prompt line for
  the active account; see `AGY_PROMPT_SEGMENT_*` in the specification.
- `agy-cli models [--format text|json]` lists parsed model IDs and display names, retaining unparsed lines.
- `agy-cli usage [--format text|json]` reports usage and shared rate-limit windows where the provider supplies the required fields.
- `agy-cli diag rate-limits --all [--format text|json]` reads usage for every saved profile
  and the live login, in bounded parallel, without writing any login.
- `agy-cli completion bash|zsh` exports shell completion.

On Linux, agy 1.6.4 and 1.6.5 use different login markers for local and SSH
shells. `auth status`, `save` and `current` follow the caller and warn when the
markers disagree. Managed sessions, renewal and remote transfers use the
marker inside `antigravity-cli`. Switching or installing aligns both markers.
If `auth use` or `auth remote pull --write-active` would overwrite a separate
unsaved login selected by your shell, run `agy-cli auth save <name>` first.
An access-only login cannot overwrite a renewable profile, even with `--yes`.
agy-cli invokes agy with `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` on every platform.
The other commands run `agy --version`, `agy models`,
`agy usage --json` and `agy login --status`. The logged-in output shapes have
not yet been captured from a real provider; fixtures are synthetic. See the
[specification](docs/specs/agy-cli.md) for output and exit codes.
