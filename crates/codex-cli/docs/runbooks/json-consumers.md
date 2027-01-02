# codex-cli JSON Consumers Runbook

## Scope

This runbook covers service consumption of `codex-cli` JSON output for:

- `diag rate-limits` (single/all/async)
- `account reset-rate-limits`
- `account select`
- `auth login|use|save|remove|refresh|auto-refresh|status|current|sync|remote pull`
- `prompt-segment status`
- `agent run`

Shared baseline guidance:

- `docs/specs/cli-service-json-contract-guideline-v1.md`

Codex-specific contract source:

- `crates/codex-cli/docs/specs/codex-cli-diag-rate-limits-and-auth-json-contract-v1.md`
- `crates/codex-cli/docs/specs/codex-cli-account-reset-rate-limits-json-contract-v1.md`
- `crates/codex-cli/docs/specs/codex-cli-account-select-json-contract-v1.md`

## Provider-specific schema routing

- `diag rate-limits` => `schema_version=codex-cli.diag.rate-limits.v1`
- `account reset-rate-limits` =>
  `schema_version=codex-cli.account.reset-rate-limits.v1`
- `account select` => `schema_version=codex-cli.account.select.v1`
- `auth *` => `schema_version=codex-cli.auth.v1`
- `prompt-segment status` => `schema_version=codex-cli.prompt-segment.v1`
- `agent run` success/post-preflight result =>
  `schema_version=cli.codex-cli.execution-capsule.receipt.v1`
- `agent run` preflight failure =>
  `schema_version=cli.codex-cli.execution-capsule.error.v1`

## Codex-specific integration notes

- `auth login` stable method values:
  - `chatgpt-browser`
  - `chatgpt-device-code`
  - `api-key`
- `auth save` overwrite confirmation failure code:
  - `overwrite-confirmation-required`
- `auth save` refuses (exit `1`) to overwrite a stored login that has a refresh token with an
  active file that has none, even with `--yes`:
  - `refresh-token-downgrade-refused`
- `auth use`, `auth login`, `auth remote pull` and configured remote refreshes (including automatic refresh)
  archive an unsaved login before replacement and list new files in `result.archived_files`.
  Remote `auth refresh` omits `result.refreshed_at` when the authority supplies no time.
  If they cannot protect the login, they keep it and exit `1`:
  - `login-protection-failed`. Never retry automatically with `--discard-unsaved`.
- `auth remove` can refuse before confirmation (exit `1`, `sole-refresh-token-refused`, `error.details.removed=false`).
  Check for another current login for the same identity before deciding whether to pass `--force`.
  Never retry automatically with `--force`. JSON mode still requires `--yes` to confirm (exit `64`, `usage-error` if missing).
- `auth status` exits `0` for unauthenticated states and reports the machine-readable reason in `result.reason`.
- `auth refresh` may report `result.remote_sync=true` with `remote_ssh` and `remote_name` when default active-auth refresh delegates to a
  configured remote token authority; in that mode `synced=false` because local secret files are not overwritten with access-only auth.
- `prompt-segment status` exits `0` for non-rendering states and reports the machine-readable reason in `result.reason`.
- `auth current` secret-dir resolution failure codes:
  - `secret-dir-not-configured`
  - `secret-dir-not-found`
  - `secret-dir-read-failed`
- `agent run` keeps its detailed `result` on post-preflight failure and also
  provides the required top-level `error`; preflight failures provide only
  `error`.
- `agent run` receipts carry the effective supervisor policy in
  `result.mcp_mode` (`disabled|inherited`) and `result.supervisor_runtime`
  (`governance-projected|inherited`). `disabled` always pairs with
  `governance-projected` and `inherited` with `inherited`; branch on
  `result.mcp_mode` when a consumer needs to know whether external MCP tools
  could have been available.
- `agent run` supervisor-policy failure codes, all with
  `error.details.retryable` and `error.details.next_action`:
  - `capsule-supervisor-unsupported` (`65`, preflight, not retryable)
  - `capsule-supervisor-home-failed` (`65`, preflight, usually retryable)
  - `capsule-supervisor-config-invalid` (`65`, preflight, not retryable)
  - `capsule-project-mcp-undeclared` (`65`, preflight, not retryable)
  - `codex-supervisor-startup-timeout` (`1`, post-preflight, conditionally
    retryable, and always accompanied by a detailed `ok: false` receipt)
- A consumer must never retry a `disabled`-mode rejection by silently switching
  to `--mcp-mode inherited`; that widens the supervisor's external tool surface
  and is an explicit operator decision.
- `agent run` writes supervisor progress and the inherited-mode notice to
  stderr only. JSON stdout stays a single envelope; do not parse stderr as JSON.
- `diag rate-limits` may include optional live-only
  `reset_credits.available_count`. Do not infer zero when the field is absent;
  cached and malformed upstream metadata deliberately omit it.
- `account reset-rate-limits` is a mutation. Non-interactive callers must pass
  `--yes` and a canonical lowercase UUID as `--idempotency-key`, then retain
  that UUID for retries of the same logical action. Never generate a new key for
  a retry whose result is unknown.
- `account select` is read-only on profile secrets. On failure,
  `error.details.candidates` still carries the per-profile capacity summary. An
  agent-session account broker should treat `no-account-with-capacity` as
  "no failover target" rather than as a transport error.

## Consumer checklist

1. Follow the shared parsing/retry baseline from `docs/specs/cli-service-json-contract-guideline-v1.md`.
2. Route logic by both `command` and codex schema ids above.
3. Treat informational metadata (for example `raw_usage`) as optional.
4. Keep provider-specific behavior handling in codex caller code paths only.

Example commands:

```bash
codex-cli diag rate-limits --format json alpha.json
codex-cli diag rate-limits --all --format json
codex-cli account reset-rate-limits --yes --idempotency-key 8ae96ff3-3425-4f4c-8772-b6fd61502868 --format json alpha.json
codex-cli account select --strategy next-with-capacity --after alpha --exclude beta --format json
codex-cli auth login --format json
codex-cli auth login --format json --device-code
codex-cli auth login --format json --api-key
codex-cli auth save --format json --yes team-alpha.json
codex-cli auth remove --format json --yes team-alpha.json
codex-cli auth auto-refresh --format json
codex-cli auth status --format json
codex-cli auth current --format json
codex-cli auth remote pull --ssh host-a --name team --access-only --write-active --format json
codex-cli prompt-segment status --format json
codex-cli agent run --capsule /absolute/private/capsule --format json
codex-cli agent run --capsule /absolute/private/capsule --mcp-mode inherited --format json
```
