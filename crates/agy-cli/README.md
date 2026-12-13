# agy-cli

A companion to the Antigravity CLI: read-only status, models and usage, plus
account profiles and a prompt segment with the same contract as `codex-cli`.
Install `agy` separately and sign in using its own interface. `AGY_CLI_BIN`
selects the executable; it defaults to `agy` on `PATH`.

- `agy-cli auth status [--format text|json]` reports installation, version, login state and the account email.
- `agy-cli auth save|use|remove|current <name>` manages saved logins in
  `AGY_SECRET_DIR` (default `~/.config/agy_secrets`, mode 600). `use` installs a
  profile atomically and keeps the previous login restorable.
- `agy-cli prompt-segment [status|check]` prints one cached prompt line for
  the active account; see `AGY_PROMPT_SEGMENT_*` in the specification.
- `agy-cli models [--format text|json]` lists parsed model IDs and display names, retaining unparsed lines.
- `agy-cli usage [--format text|json]` reports usage and shared rate-limit windows where the provider supplies the required fields.
- `agy-cli completion bash|zsh` exports shell completion.

Only the account commands read or write the live login (the token file under
`$HOME/.gemini/antigravity-cli/`, or the macOS login Keychain item); token
values are never printed. The other commands run `agy --version`, `agy models`,
`agy usage --json` and `agy login --status`. The logged-in output shapes have
not yet been captured from a real provider; fixtures are synthetic. See the
[specification](docs/specs/agy-cli.md) for output and exit codes.
