# agy-cli

A companion to the Antigravity CLI: read-only status, models and usage, plus
account profiles and a prompt segment with the same contract as `codex-cli`.
Install `agy` separately and sign in using its own interface. `AGY_CLI_BIN`
selects the executable; it defaults to `agy` on `PATH`.

- `agy-cli auth status [--format text|json]` reports installation, version, login state and the account email.
- `agy-cli auth save|use|remove|current <name>` manages saved logins in
  `AGY_SECRET_DIR` (default `~/.config/agy_secrets`, mode 600). `use` installs a
  profile atomically and keeps the previous login restorable.
- `agy-cli auth remote export --access-only` prints the live login without its
  refresh token for SSH transport. `agy-cli auth remote pull --ssh <host>
  --access-only --write-active [--format json]` fetches that from the refresh
  authority and installs it atomically (mode 600) as the live login, so a
  replica never holds a refresh token and cannot refresh on its own. Export
  first refreshes an expiring token by running agy on the authority, and
  refuses to hand out a stale one; pull again before the hour-long token expires.
- `agy-cli prompt-segment [status|check]` prints one cached prompt line for
  the active account; see `AGY_PROMPT_SEGMENT_*` in the specification.
- `agy-cli models [--format text|json]` lists parsed model IDs and display names, retaining unparsed lines.
- `agy-cli usage [--format text|json]` reports usage and shared rate-limit windows where the provider supplies the required fields.
- `agy-cli diag rate-limits --all [--format text|json]` reads usage for every saved profile
  and the live login, in bounded parallel, without writing any login.
- `agy-cli completion bash|zsh` exports shell completion.

Only the account and remote commands read or write the live login, the token
file under `$HOME/.gemini/antigravity-cli/`; token values are never printed.
Every `agy` invocation sets `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1`, so on macOS
agy keeps its login in that file rather than the login Keychain.
The other commands run `agy --version`, `agy models`,
`agy usage --json` and `agy login --status`. The logged-in output shapes have
not yet been captured from a real provider; fixtures are synthetic. See the
[specification](docs/specs/agy-cli.md) for output and exit codes.
