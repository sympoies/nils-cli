# agy-cli

A read-only companion to the Antigravity CLI. Install `agy` separately and sign
in using its own interface. `AGY_CLI_BIN` selects the executable; it defaults
to `agy` on `PATH`.

- `agy-cli auth status [--format text|json]` reports installation, version, login state and any reported email.
- `agy-cli models [--format text|json]` lists parsed model IDs and display names, retaining unparsed lines.
- `agy-cli usage [--format text|json]` reports usage and shared rate-limit windows where the provider supplies the required fields.
- `agy-cli completion bash|zsh` exports shell completion.

The wrapper does not open credential files. It runs `agy --version`,
`agy models`, and `agy usage --json`; the upstream program owns its own
authentication behavior. The logged-in output shapes have not yet been captured
from a real provider; fixtures are synthetic. See the
[specification](docs/specs/agy-cli.md) for output and exit codes.
