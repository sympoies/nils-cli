# codex-cli

## Overview

codex-cli is a provider-specific Rust CLI for OpenAI/Codex workflows: Codex execution wrappers, auth/secret management, Codex diagnostics,
config output, and prompt-segment rendering. Runtime wiring is owned by `codex-cli` adapters with shared `nils-common::provider_runtime` helpers
for common primitives.

## Usage

```text
Usage:
  codex-cli <group> <command> [args]
  codex-cli prompt-segment [options]
  codex-cli completion <shell>

Groups:
  agent           prompt | advice | knowledge | commit | resume | run | doctor
  account         reset-rate-limits | select
  auth            login | use | save | remove | refresh | auto-refresh | status | current | sync | remote pull
  diag            rate-limits
  config          show | set
  prompt-segment  check | status | (render options)
  completion      bash | zsh

Help:
  codex-cli help
  codex-cli <group> help
```

## Scope boundary

| Job                                                                                              | Primary owner                                          |
| ------------------------------------------------------------------------------------------------ | ------------------------------------------------------ |
| Shared provider runtime helpers (`auth/path/config/exec/error`)                                  | `nils-common::provider_runtime` + `codex-cli` adapters |
| OpenAI/Codex auth, Codex prompt wrappers, Codex rate-limit diagnostics, prompt-segment rendering | `codex-cli`                                            |
| Unsupported commands/groups                                                                      | clap usage error (`64`)                                |

- `codex-cli` owns only provider-specific OpenAI/Codex operations (`agent`,
  `account`, `auth`, `diag rate-limits`, `config`, `prompt-segment`,
  `completion`).
- Existing `codex-cli` commands stay stable for provider-specific workflows.
- Unknown groups/subcommands are deterministic usage errors (`64`).

## Commands

### agent

- `prompt [--runtime isolated|inherited] [--ephemeral] [PROMPT...]`: Run a raw prompt through `codex exec`.
- `advice [--runtime isolated|inherited] [--ephemeral] [QUESTION...]`: Request actionable engineering advice.
- `knowledge [--runtime isolated|inherited] [--ephemeral] [CONCEPT...]`: Request a concept explanation.
- `commit [--runtime isolated|inherited] [--ephemeral] [-p|--push] [-a|--auto-stage] [EXTRA...]`: Run the semantic-commit workflow.
- `doctor [--format text|json]`: Probe isolated-runtime flags, features,
  temporary-home/auth bridging, instruction and skill isolation, and the private child
  home's hook surface without an API request. `hook_isolation` asserts that the
  child home carries only its generated notice in `config.toml` and has no
  `hooks.json` or `hooks/` entry. It is checked before and after the probe and reported
  as `hook_isolation_method: child-home-hook-surface`. Hook *execution* is not
  observable here, because no non-model `codex` subcommand runs config-defined
  lifecycle hooks and doctor must not spend a model turn; the execution-side
  guarantee is `--disable hooks`, reported as `features.hooks` in the same
  payload. `skill_isolation` checks that synthetic home and project skill
  descriptions are absent from model-visible input.
- `resume <SESSION_ID> [--cd <dir>]`: Resolve the session's recorded working directory from local Codex history and launch
  `codex resume <SESSION_ID> --cd <cwd> --no-alt-screen` there, propagating Codex's exit status. Run it from any directory. Fails without
  launching Codex (`65`) when the id is unknown or matches more than one recorded directory; pass `--cd` to override the resolved directory
  for a repository that moved.
- `run --capsule <dir> [--allow-host-access] [--mcp-mode disabled|inherited]
  [--format text|json]`: Validate
  and run a private Execution Capsule through a Codex supervisor.
  Workspace capsules retain `workspace-write`; host capsules require the
  operator to pass `--allow-host-access` and use `danger-full-access`. Host
  receipts are `supervisor-trusted`, not tamper-resistant against a malicious
  same-UID process.

Agent flag notes:

- `--runtime isolated` is the default for one-shot commands. It creates a
  temporary `CODEX_HOME` containing only an auth symlink, ignores user/project
  rules, disables hooks/plugins/apps/memory/goals/subagents, and always runs
  ephemerally without the dangerous bypass flag. Ambient home and ancestor
  `.agents/skills` / `.codex/skills` entries are disabled by canonical skill path,
  including linked skill directories. Project discovery stops at the nearest
  `.git` marker and uses cwd alone outside Git; the child receives the same
  explicit project-root marker. Dangling skill links are ignored, while
  unreadable directories fail closed.
- Administrator skill scope
  (`/etc/codex/skills`) is outside this user/project inventory; administrator-managed
  Codex requirements remain authoritative. Automatic skill instructions, bundled
  skills, and authenticated cloud skills are disabled as well. An unreadable skill inventory or an encoded
  inventory over the 64 KiB launch budget fails before the
  model starts with `isolated-runtime-unsupported`.
- `--runtime inherited` explicitly restores the historical full-home executor and
  its `CODEX_ALLOW_DANGEROUS_ENABLED=true` gate. `agent resume` is always inherited.
- `--ephemeral` is a compatibility no-op in isolated mode and keeps its existing
  forwarding behavior in inherited mode.
- Isolated `agent commit` exposes only staged-context to the model, accepts
  strict structured message fields, detects HEAD/index drift, and delegates the
  commit exclusively to `semantic-commit`. Message fields reject control
  characters and invalid scopes before commit invocation. Scopes use lowercase
  ASCII letters, digits, `.`, `_`, and `-`. Header width follows
  `SEMANTIC_COMMIT_HEADER_WIDTH` (default: 100 Unicode characters), matching
  `semantic-commit`. If the configured model is rejected
  for a ChatGPT account, message generation retries with `gpt-6-luna`, then
  with the Codex account default if Luna is also rejected.
  The inherited path stops with a missing-dependency error when `semantic-commit` is absent.
- `resume --cd <dir>`: Bypass automatic cwd resolution and resume in `<dir>` (must be an existing directory).
- `agent run` is separate from the isolated/inherited one-shot prompt modes. It
  deliberately retains project instructions, home instructions, hook
  configuration and trust state, rules, signing, and sandboxing; it never passes
  `--ignore-user-config`, `--ignore-rules`, or
  `--dangerously-bypass-approvals-and-sandbox`. Retaining hook configuration is
  not a claim that hooks run: on Codex `0.145.0`, `codex exec` executed no
  config-defined lifecycle hook in either MCP mode, so the configuration is
  preserved for wherever Codex honors it. Repository Git hooks are unaffected
  because the capsule script invokes Git directly. See the
  [Execution Capsule v1 specification](docs/specs/execution-capsule-v1.md).
- `--mcp-mode disabled` is the default. The supervisor runs in a private
  governance-projected `CODEX_HOME` that carries home instructions, the hook
  feature, hook tables, and rekeyed hook trust state, bridges authentication by
  symlink, and registers no MCP server. Plugin and app discovery is disabled
  explicitly, so no configured direct, plugin-provided, or app-provided MCP
  server starts and no external OAuth refresh is attempted.
- `--mcp-mode inherited` is an explicit per-invocation escape hatch that
  restores the full active Codex home, including MCP, plugins, apps, and
  skills. There is no environment variable or configuration default for it, and
  `disabled` never falls back to it: a supervisor that cannot enforce the
  no-MCP contract fails closed with `capsule-supervisor-unsupported`.
- A project `.codex/config.toml` that declares MCP, plugin, app, or connector
  authority fails closed with `capsule-project-mcp-undeclared` before Codex
  starts. Use `--mcp-mode inherited` when a capsule genuinely needs it.
- The runner prints its supervisor phase to stderr and terminates a supervisor
  that produces no first JSONL event within an internal 60-second deadline with
  `codex-supervisor-startup-timeout`, instead of appearing hung. The deadline
  bounds startup only; there is no total model-execution timeout.
- The capsule's `run.sh` remains directly runnable with
  `bash /absolute/capsule/run.sh`. The supervised route independently checks
  the manifest, script digest, optional Git preconditions, exact script
  execution, post-supervision integrity, and declared validation commands,
  then writes owner-only schema/JSONL/final/receipt artifacts.
  See the [Execution Capsule v1 specification](docs/specs/execution-capsule-v1.md).

### auth

- `login [--api-key|--device-code] [--discard-unsaved]`: Login via ChatGPT browser flow (`chatgpt-browser`, default), ChatGPT device-code flow
  (`chatgpt-device-code`), or API key flow (`api-key`). `--api-key` and `--device-code` are mutually exclusive (`64` on invalid usage).
  An [unsaved login](#unsaved-logins) is archived before the upstream `codex login` starts.
- `use [--discard-unsaved] <name|name.json|email>`: Switch to a secret by name/name.json or email. An
  [unsaved login](#unsaved-logins) is archived before it is replaced.
- `save [--yes] <secret|secret.json>`: Save active `CODEX_AUTH_FILE` into `CODEX_SECRET_DIR`. Secret files are normalized to `.json`; if
  target exists, interactive mode prompts for overwrite, while non-interactive and JSON mode require `--yes` to overwrite.
- `remove [--yes] [--force] <secret|secret.json>`: Remove a stored login from `CODEX_SECRET_DIR`. The name defaults to a `.json` suffix.
  If the file has a real refresh token, another stored login or the active auth file must have a real refresh token for the same identity
  and account. A copy with a provably older `last_refresh` does not count. Missing or invalid timestamps do not establish an order.
  Removal stops before confirmation if the target identity is unknown or a login file cannot be parsed.
  After an interactive confirmation, removal checks the target and its copies again before deleting the file.
  Use `--force` only if you accept losing the last refresh token. It still prompts for confirmation.
  Non-interactive and JSON callers must pass `--yes` to confirm. This alone never overrides the guard.
- `refresh [secret.json]`: Refresh OAuth tokens. With `CODEX_AUTH_REMOTE_SSH` set, the default active-auth refresh delegates to the
  remote token authority and imports access-only auth. When the active auth matches a stored secret, that matched secret name is preferred
  over `CODEX_AUTH_REMOTE_NAME`; explicit `secret.json` targets still use local `refresh_token`.
- `auto-refresh`: Refresh stale tokens across auth + secrets. In remote-authority mode it refreshes only the active auth file through remote
  access-only sync and does not overwrite local secret files.
- `status`: Report active auth readiness without exposing token or API-key material.
- `current`: Show which secret matches `CODEX_AUTH_FILE`.
- `sync` copies `CODEX_AUTH_FILE` to matching secrets. To replace a refresh token, the active login needs a real refresh token and
  a later `last_refresh`. Equal times allow an update only when the token is the same. Missing, blank or invalid times on either side
  and ties with different tokens report `refresh-order-unknown`. Check the active login before explicitly replacing a stored login
  with `auth save --yes <name>`. Sync discovers matching files, locks them with the active login, and uses one fresh active
  snapshot for the comparison and copy. If a matching secret changes between the initial read and
  the digest check, sync reports `secret-changed` and leaves the secret and timestamp untouched. Run sync again to compare
  the current files.
- Local credential writers wait for the affected logins before updating them. A lock failure stops the write. After a failed
  token exchange, check the login before retrying because the server may already have rotated the token.
- `remote pull --ssh <host> --name <secret> --access-only --write-active [--refresh]`: Pull access-only auth from a remote token authority
  over SSH and write it to `CODEX_AUTH_FILE`. The local file never receives `refresh_token`; the remote authority remains the only
  refresh-token writer. `--refresh` explicitly asks the remote authority to refresh the named secret before export; without it, pull only
  exports the authority's current access/id/account fields. SSH finishes before pull locks and rereads the local login.
  Each export, including a fallback after a failed refresh, passes `-o ControlPath=none` to SSH to open its own connection.
  SSH still uses the configured host alias, keys and port.
  Remote imports preserve the authority's `last_refresh`. If it is missing, the import removes the old timestamp cache
  and leaves the time unknown. A local token exchange still records the exchange time.
- `remote export --name <secret> --access-only [--refresh]`: Print a stored secret's access-only payload for the SSH transport. This is the
  authority half of `remote pull` and is hidden from `--help`. The payload carries live access tokens, so a terminal stdout is refused: no
  payload is printed on either stream, the command exits `64`, and stderr names the refusal and `--allow-tty`. The refusal precedes
  `--refresh`, so a refused export renews and writes nothing. Redirect stdout to a file or pipe it, or pass `--allow-tty` when the
  operator really means the terminal. `remote pull` runs the export over SSH with a piped stdout, so it is unaffected.
  Export locks the stored login through payload capture. With `--refresh`, the same lock set protects the exchange and
  sync to matching active auth. If the refreshed secret cannot safely replace the active refresh token under the sync
  rules above, stderr explains why. The active login and timestamp stay unchanged and export still returns the payload.

#### Unsaved logins

`auth use`, `auth login` and `auth remote pull` can replace the active login. The same applies to configured remote
refreshes, including `auth auto-refresh` and refresh before execution. Before losing a refresh token they archive the login in
`recovery/` inside the resolved secret directory (`CODEX_SECRET_DIR`, or `~/.config/codex_secrets` by default). The directory
has mode `0700` and each file has mode `0600`. The commands compare the active login with the stored logins for the same
identity and account. `auth use` does this after its usual sync, and `auth login` never syncs.

| Stored login for the same identity and account | Result |
| --- | --- |
| Holds the same refresh token | No archive |
| Holds a different token and has a later `last_refresh` | No archive |
| Holds a different token, and is older or the order is unknown | Archive |
| Has no refresh token, is a link to the active file, or does not exist | Archive |

- A missing or access-only login needs no archive. A login that holds a refresh token but has no
  readable identity is archived, and so is a damaged file.
- `auth login` checks the configured active file and the upstream file, `$CODEX_HOME/auth.json` (`~/.codex/auth.json` by
  default). It does not check a login that Codex keeps in a system keyring.
- Each new archive prints one line on stderr and appears in `result.archived_files`. Neither contains credential content. An
  identical login is archived only once.
- If the login cannot be read, locked or archived, the command exits `1` and keeps it. `auth login` then does not start Codex.
- If protection fails before execution, the command stops without running the prompt. A transport error still allows
  execution with the existing login.
- `--discard-unsaved` skips the archive and can lose the refresh token. Only explicit `auth login`, `auth use`,
  `auth remote pull` and configured remote `auth refresh` accept it. No environment variable or confirmation enables it.
- To restore a login, copy the archive into the secret directory under a new name, then switch to it:
  `cp "$CODEX_SECRET_DIR/recovery/<file>.login" "$CODEX_SECRET_DIR/<name>.json"` and `codex-cli auth use <name>`.
- Archives do not expire, and no profile command lists, syncs or removes them. They hold live credentials, so delete the
  files you no longer need.
- `auth login` releases the credential locks before Codex starts, because Codex waits for you while other writers wait only
  ten seconds. A program that changes the login after that point is not covered by the archive. A program that ignores the
  locks can also change the login during `auth use` or remote import. Both recheck the login just before writing.

Auth examples:

- `codex-cli auth login`: ChatGPT browser login.
- `codex-cli auth login --device-code`: ChatGPT device-code login.
- `codex-cli auth login --api-key`: OpenAI API key login.
- `codex-cli auth save team-alpha`: Save to `team-alpha.json` and prompt before overwrite when applicable.
- `codex-cli auth save --yes team-alpha.json`: Force overwrite without prompt. It still refuses to replace a stored login that has
  a refresh token with an active file that has none.
- `codex-cli auth remove --yes team-alpha`: Remove `team-alpha.json` if the refresh-token check passes.
- `codex-cli auth status --format json`: Check active auth readiness for automation.
- Import auth-host's current access-only `team` auth into the active local auth file:
  `codex-cli auth remote pull --ssh auth-host --name team --access-only --write-active`
- Configure a replica to delegate default active-auth refresh to `host-a`:
  `eval "$(codex-cli config set remote-ssh host-a)" && eval "$(codex-cli config set remote-name team)"`

### account

- `reset-rate-limits [--yes] [--idempotency-key <uuid>] [--no-refresh-auth]
  [--format <text|json>] [secret.json]`: Consume one earned reset credit for
  one ChatGPT-authenticated account. Automation must pass both `--yes` and a
  canonical lowercase UUID. Interactive use shows the current earned-credit
  count and defaults the confirmation prompt to no.
- The command reports only the stable outcome
  `reset|nothing_to_reset|no_credit|already_redeemed`; provider credit IDs,
  tokens, account IDs, absolute paths, and raw provider bodies are never emitted.
- `select --strategy <current-default|next-with-capacity|default-with-capacity>
  [--after <nick>] [--exclude <nick>]... [--format <text|json>]`: Select one
  `CODEX_SECRET_DIR` profile and report each candidate's capacity (`available`
  when every window has at least 1% remaining). Fresh entries in the shared
  rate-limit cache (`CODEX_RATE_LIMITS_CACHE_TTL`) are reused. Capacity
  strategies fetch only cache misses, without auth refresh, and write them
  back. Ties break by nickname order. Output carries nicknames, percentages,
  and epochs only. The contract, including how an `agent-session` account
  broker can delegate to this command, is in
  `docs/specs/codex-cli-account-select-json-contract-v1.md`.

### diag

- `rate-limits [options] [secret.json]`: Rate-limit diagnostics. Options: `-c/--clear-cache`, `-d/--debug`, `--cached`,
  `--no-refresh-auth`, `--usage-only`, `--format <text|json>`, `--json`, `--one-line`, `--all`, `--async`, `--watch`, `--jobs <n>`.
  `--usage-only` skips the reset-credit details request and marks credits as not queried in JSON.
  `--no-refresh-auth` also keeps the run from mirroring the active auth file into stored logins, so a read-only usage poll does not
  write credential files.
- `--cached` reads cache only. Freshness is controlled by `CODEX_RATE_LIMITS_CACHE_TTL` (default `3m`); stale cache is rejected unless
  `CODEX_RATE_LIMITS_CACHE_ALLOW_STALE=true`.
- Cached quota values have a fixed display ceiling independent of the freshness
  TTL: values are eligible through 599 seconds and omitted at 600 seconds.
  `CODEX_RATE_LIMITS_CACHE_ALLOW_STALE=true` never bypasses this ceiling. A
  `fetched_at` timestamp up to 5 seconds in the future is tolerated for clock
  skew; a timestamp further ahead fails closed. Cache/auth files are retained,
  and prompt refresh/retry continues without rendering expired percentages.
- `--watch` refreshes output every 60 seconds until interrupted and requires `--async`.
- Live responses expose earned reset credits as optional JSON
  `reset_credits.available_count`. Live diagnostics prefer the dedicated
  `/wham/rate-limit-reset-credits` response and fall back to the count embedded
  in `/wham/usage` when that details request is unavailable or malformed. The
  all-account text table shows `Resets` as the rightmost, right-aligned column.
  Cached results omit reset credits because
  this mutable capability is never persisted.

### config

- `show`: Print effective configuration values.
- `set <key> <value>`: Emit a shell snippet for the current shell.
- Use `set notice.hide_rate_limit_model_nudge true --persist` to suppress the
  Codex rate-limit model picker. Set `CODEX_HOME` to select the home.

  ```bash
  CODEX_HOME="$selected_codex_home" codex-cli config set notice.hide_rate_limit_model_nudge true --persist
  ```

  The command follows the Codex home selection used for launches (a nonempty
  `CODEX_HOME`, then `$HOME/.codex`, then `.codex` when `HOME` is unavailable).
  It creates `config.toml` if needed, preserves other settings and comments,
  and succeeds without a rewrite when the preference is already `true`.
  It exits with status `1` if the file contains malformed TOML, leaving it
  untouched. Isolated one-shot and default capsule supervisor launches include
  the preference in their private child homes.

### prompt-segment

- `prompt-segment [--no-5h] [--ttl <duration>] [--time-format <strftime>] [--show-timezone] [--refresh]`: Render or refresh the prompt
  segment. Default reset time uses local time without timezone; `--show-timezone` adds the local offset.
- `prompt-segment check`: Exit `0` only when prompt-segment output is enabled and the active auth file has ChatGPT/OAuth credentials usable
  by the prompt segment. This command is intended for Starship `when` gates.
- `prompt-segment status [--format text|json]`: Report prompt-segment readiness, cache state, and the reason it would or would not render.

### completion

- `completion <bash|zsh>`: Print the shell completion script for the requested shell to stdout.

## JSON contract (service consumers)

- Human-readable text is the default output mode.
- Machine-readable JSON mode is explicit: use `--format json` (preferred) or `--json` where supported for compatibility.
- Contract specs: `docs/specs/codex-cli-diag-rate-limits-and-auth-json-contract-v1.md`,
  `docs/specs/codex-cli-account-reset-rate-limits-json-contract-v1.md`, and
  `docs/specs/codex-cli-account-select-json-contract-v1.md`
- Consumer runbook: `docs/runbooks/json-consumers.md`
- Covered surfaces: `agent run`, `account reset-rate-limits|select`, `diag rate-limits` (single/all/async),
  `auth login|use|save|remove|refresh|auto-refresh|status|current|sync|remote pull`, and `prompt-segment status`.

## Environment

- `CODEX_CLI_AGENT_RUNTIME`: `isolated` (default) or explicit `inherited` for one-shot agent commands.
- `CODEX_ALLOW_DANGEROUS_ENABLED`: gate for inherited `agent` commands (default: `false`).
- `CODEX_CLI_MODEL`: `codex exec` default model (default: `gpt-6-luna`).
- Persist a model with `codex-cli config set model gpt-6-luna --persist`.
  The file is `$XDG_CONFIG_HOME/codex-cli/config.toml`, or
  `~/.config/codex-cli/config.toml` when XDG_CONFIG_HOME is unset. Model
  precedence is `CODEX_CLI_MODEL` environment, then this file, then the built-in
  default. Without `--persist`, `config set` keeps printing a shell export.
- `CODEX_CLI_REASONING`: `codex exec` default reasoning level (default: `medium`).
- `CODEX_CLI_EPHEMERAL_ENABLED`: append `--ephemeral` to `codex exec` for agent commands (default: `false`).
- `CODEX_AUTH_LOCK_DIR` selects an existing private directory for [credential locks](../nils-common/README.md#credential-locks).
  By default, `alpha.json` uses the sibling `alpha.json.lock`. With the override, the filename is the lowercase SHA-256 hex digest
  of the absolute credential path bytes followed by `.lock`. Resolve the parent directory and keep the filename unchanged.
  With the override, use the exact filename spelling listed in the directory, even on case-insensitive filesystems.
  External writers must follow the same protocol. The upstream login program does not automatically participate.
- `CODEX_SECRET_DIR`: secret directory path (default: `~/.config/codex_secrets`).
- `CODEX_AUTH_FILE`: active auth file path (default: `~/.agents/auth.json`).
- `CODEX_SECRET_CACHE_DIR`: secret timestamp cache directory. If unset, resolver order is:
  `ZSH_CACHE_DIR/codex/secrets` -> `ZDOTDIR/cache/codex/secrets` -> `~/.config/zsh/cache/codex/secrets`.
- `CODEX_RATE_LIMITS_CACHE_TTL`: `diag rate-limits --cached` and `account select` cache freshness TTL
  (default: `3m`; supports `s|m|h|d|w` suffixes or raw seconds).
- `CODEX_RATE_LIMITS_CACHE_ALLOW_STALE`: allow stale cache in `--cached` mode (default: `false`).
- `CODEX_RATE_LIMITS_DEFAULT_ALL_ENABLED`: default `diag rate-limits` to `--all` when no target is provided (default: `false`).
- `CODEX_PROMPT_SEGMENT_ENABLED`: enable prompt-segment output (default: `false`; set `true` to enable).
- `CODEX_PROMPT_SEGMENT_TTL`: prompt-segment cache TTL override (default: `3m`; supports `s|m|h|d|w` suffixes or raw seconds).
- `CODEX_PROMPT_SEGMENT_ZSH_ESCAPE_ENABLED`: escape `%` as `%%` for zsh prompt expansion when a Starship adapter embeds output in `PROMPT`
  (default: `false`; set `true` only for zsh prompt adapters).
- `CODEX_AUTO_REFRESH_ENABLED`: enable token refresh behavior for `auth auto-refresh`, `diag rate-limits`, and prompt-segment
  retry-on-401 paths
  (default: `false`; leave unset/false on multi-machine setups unless one machine intentionally owns refresh).
- `CODEX_AUTO_REFRESH_MIN_DAYS`: `auth auto-refresh` minimum token age threshold (default: `5`).
- `CODEX_AUTH_REMOTE_SSH`: SSH host alias for a remote Codex token authority. When paired with `CODEX_AUTH_REMOTE_NAME`, default
  `auth refresh` delegates to remote access-only sync instead of reading local `refresh_token`.
- `CODEX_AUTH_REMOTE_NAME`: remote authority secret name used by delegated active-auth refresh.
- `CODEX_AUTH_REMOTE_REFRESH`: when truthy, delegated remote refresh asks the authority to refresh before exporting. Default is unset/false;
  leave false when the authority's own timer owns freshness.

## Dependencies

- `codex` is required for `agent` commands.
- `git` is required for `agent commit`.
- `semantic-commit` is required for `agent commit` in both runtime modes. `git-scope`
  remains optional.
- `ssh` is required for `auth remote pull`.
- `agent resume` reads local Codex session history under `$CODEX_HOME/sessions` (default `~/.codex/sessions`); the shared resolver lives in
  `nils-provider-resume`.

## Exit codes

- `0`: success and help output.
- `2`: an ambiguous or unmatched account target (`auth use`, `auth current`),
  or credential state a command needs is missing (for example `auth refresh`
  without a refresh token).
- `64`: usage or argument errors, including a missing or extra positional
  argument, which clap reports as plain usage text.
- `65`: invalid input data, including an invalid capsule, missing host-access
  acknowledgement, or an `agent resume` id that cannot be resolved.
- `1`: operational errors.

## Contract sign-off checklist

- [ ] `cargo test -p nils-codex-cli --test main_entrypoint --test dispatch`
- [ ] `rg -n "codex-cli\\.diag\\.rate-limits\\.v1|codex-cli\\.auth\\.v1" crates/codex-cli/docs/specs/codex-cli-diag-rate-limits-and-auth-json-contract-v1.md`
- [ ] `NILS_WRAPPER_MODE=debug ./wrappers/codex-cli unknown-group` exits `64` with clap usage error output.

## Docs

- [Docs index](docs/README.md)
- [Execution Capsule v1](docs/specs/execution-capsule-v1.md)
- [JSON consumers runbook](docs/runbooks/json-consumers.md)
