# Serve account brokers and switching v1

Part of [Serve API v1](serve-api-v1.md). Its scope and shared rules also apply here.

## Account inventory

- `GET /codex/accounts` — authenticated nickname-only account inventory from the configured host
  credential broker: `{ "machine", "provider": "codex", "accounts": [{ "account", "label"?, "plan"? }],
  "selection_strategies", "readiness" }`. `selection_strategies` lists the broker-advertised selectors
  the daemon understands (`current_default`, `default_with_capacity`, `next_with_capacity`); `provider`
  and `selection_strategies` are additive. The `readiness` projection reports whether the installed Codex
  version meets the minimum app-server floor and currently advertises Unix listen support, with only a
  canonical provider version and stable safe reason code.

  A capable CLI also needs a usable private runtime directory (see [Session
  creation](serve-session-create-v1.md#session-creation)); otherwise readiness reports `supported: false`
  with `codex-app-server-runtime-dir-unavailable`, `codex-app-server-runtime-dir-unsafe`, or
  `codex-app-server-socket-path-too-long`. Newer stable Codex releases are accepted by capability instead
  of an exact-version allowlist; exact protocol attention remains limited to explicitly audited versions
  and otherwise falls back to hook authority. The response never contains access tokens, ChatGPT account
  ids, auth paths, or broker diagnostics. Without a configured broker the route returns `409
  codex-account-unsupported`.
- `GET /claude/accounts` — authenticated nickname-only Claude account
  inventory from the configured Claude account broker:
  `{ "machine", "provider": "claude", "accounts": [{ "account", "label"?,
  "plan"? }], "selection_strategies" }` (`provider` is additive). It never
  contains credentials or account directory paths. Without a configured broker
  the route returns `409 claude-account-unsupported`.

## Account switch route

- `PUT /sessions/{id}/account` accepts `{ "account": "nickname", "expected_session_incarnation":
  "launch-id" }` for a serve-managed Codex app-server runtime or a broker-bound Claude session; the
  response carries the provider's `codex_account` or `claude_account` projection.

  Both providers share these outcomes: an invalid nickname is `400 invalid-<provider>-account`; a
  nickname the broker does not list is `400 <provider>-account-unknown` (re-selecting the currently bound
  account is accepted, so it can cancel a queued switch; on an authentication-quarantined Claude session
  it first re-runs the credential preflight and can be refused as `claude-account-recheck-refused`, can
  perform the guarded same-account restart, and on success adds an `auth_recheck` object, see
  [operator recheck](claude-auth-recovery-v1.md#recheck-restart-and-waiting-contract-v1-additive)); a stale `expected_session_incarnation`
  is `409 <provider>-account-session-incarnation-conflict`; a daemon or session without that provider's
  broker is `409 <provider>-account-unsupported`. Claude applies a switch by relaunching; see the [Claude
  account broker](serve-accounts-v1.md#claude-account-broker).

  For Codex, at the authoritative `waiting` boundary, the daemon applies the account immediately without
  recreating tmux or resuming the provider conversation. While a turn is `working`, it instead stores an
  additive durable `next` intent and leaves `selected_account` unchanged until that intent applies
  successfully. This also applies to an unbound runtime that inherited the global default: it may queue
  its first explicit account when the request includes `supports_unbound_account_queue: true`, without
  claiming that account is already applied. The opt-in keeps daemon-first and edge-first rolling upgrades
  fail-closed.

  The public `next` projection contains only the desired nickname, revision, `queued` / `applying` /
  `failed` state, a safe failure reason, and `blocking_reason`:
  `awaiting_idle_confirmation`, `account_binding_in_progress`,
  `account_switch_failed`, or `next_invalid`. The same projection appears in
  account show, status, and list. A successful mutation response also echoes the current
  `session_incarnation`, allowing an intermediary to verify an unbound queued outcome against the request
  fence without exposing credential metadata. The control loop drains a queued intent after the live
  app-server reports no in-progress turn for the bound thread, even when the hook-derived activity
  projection has not yet caught up to `waiting`.

  After an authoritative structured usage-limit failure, an explicit queued switch can also use the
  durable terminal boundary without a live idle read. This requires a waiting
  runtime with no current turn, a failure from the currently bound account and
  revision, and no newer accepted input. Runtime, intent identity and terminal
  evidence are checked again under the record lock and account mutation gate.
  Other manual switches retain the live idle probe.

  The TUI proxy serializes account mutation with every forwarded `turn/start` until its matching provider
  response, so an accepted-but-not-yet-observed turn cannot cross that idle boundary. It resolves
  credentials through the host broker and sends Codex `account/login/start` with `chatgptAuthTokens`.
  Success flips the durable binding and clears `next`; failure preserves the applied binding and marks
  the intent failed. Prompt, terminal-input, and auto-resume submission paths fail closed while a
  selected binding is `pending` or `failed`, or while any live or malformed next intent exists, so the
  next accepted prompt uses the newly selected account. If the bounded
  `turn/start` wait cannot confirm readiness, `account_not_ready` is retryable,
  with `next_action: "inspect-account-switch"`, a recovery hint, and
  `recovery.outcome: "not_forwarded"`. Inspect account show or list; retry the
  account switch or restart if control remains blocked, then resend the prompt.

  An interrupted `applying` intent is re-queued when the session runtime restarts. The local
  `agent-session account switch` CLI shares this route's code path. Without the daemon's in-process Codex
  control it always takes the durable `next` path above, which the control loop applies before the next
  prompt. With the unbound opt-in, a binding that is `failed`, `pending`, or malformed (for example after
  a daemon restart) also accepts a queued explicit account; the binding stays fenced until the daemon, at
  `waiting`, promotes the intent into this route's immediate switch with the same incarnation fence.
  Promotion rechecks the daemon's broker roster before changing the binding or consuming the intent;
  a removed account leaves both unchanged. Terminal text and printable keys are refused before input
  when the Codex binding is not bound to this runtime, including text without a submitting Enter.
  Control-only non-submitting keys remain available for dialogs.

  Explicit resume/restart retries a valid failed selected-account binding using
  the broker's current credential. With no queued switch, a failed binding may
  pass the sealed restart-exit authorization after the existing native-idle,
  identity, empty-composer and concurrency checks. Malformed or in-flight intents
  still refuse. Ordinary daemon reconnect preserves failed bindings until an
  explicit retry; ordinary input remains fenced until the replacement binds.

  Account apply reports closed-set `failure_reason` values: broker worker,
  configuration and resolution failures are `broker_worker_failed`,
  `broker_invalid_config`, `broker_unconfigured`, `broker_invalid_response`,
  `broker_resolve_rejected`, `broker_resolve_timeout`,
  `broker_resolve_unavailable`, or `broker_resolve_failed`. Login failures are
  `login_write_failed`, `login_timeout`, `login_rejected`,
  `login_invalid_response`, `login_refresh_failed`, or `login_response_failed`.
  An unconfirmed control call records `control_apply_unconfirmed`; this
  completion preserves a cause already recorded by the control for the same
  incarnation, account and revision. These causes
  contain no credential, account identity, provider message or broker stderr.

## Account brokers

A provider's account broker is enabled by one environment variable, or by the
matching `serve --config` table: `AGENT_SESSION_CODEX_ACCOUNT_BROKER` /
`[codex_account_broker]` and `AGENT_SESSION_CLAUDE_ACCOUNT_BROKER` /
`[claude_account_broker]`. The value is a JSON argv array, never a shell
command, for example `["/opt/agent-console/bin/codex-account-broker"]`, of at
most 16 non-empty arguments of at most 4096 bytes each. The daemon appends a
verb, its arguments, and `--format json`. Every call runs in a fresh process
group with a null stdin, at most 1 MiB of stdout and stderr, and a 10 second
deadline (8 seconds for a Codex forced refresh); a timed-out broker's whole
process group is killed. Broker stderr is never projected.

Both brokers fail closed. Invalid configuration is
`<provider>-account-broker-invalid-config`; a broker that cannot start is
`-unavailable`; a non-zero exit is `-rejected`; a timeout is `-timeout`; and
malformed or oversized output, a wrong `schema_version` (or, for v2, a wrong
`provider`), and a listed account with an unsafe or duplicate nickname or
oversized or multi-line public metadata are all
`<provider>-account-broker-invalid-response`, a broker fault rather than a
client error. Account nicknames follow one rule for both providers and for the
provider CLIs: `[A-Za-z0-9][A-Za-z0-9._-]{0,63}`, so a nickname can never read
as an option (`--format`) or a dot path segment. Credential values and account
directory paths stay in daemon memory or durable session state only and are
never added to HTTP projections.

A missing broker is one condition with one status, `409
<provider>-account-unsupported`, on every route that needs it: `GET
/{provider}/accounts`, `PUT /sessions/{id}/account`, `POST /sessions` with an
explicit `<provider>_account`, and `POST /sessions/{id}/resume` of a session
bound to that provider's account. The same applies to `409
<provider>-account-session-incarnation-conflict`.

serve records the effective broker argv for each provider, from its
environment or `--config`, in the owner-private
`<state-dir>/serve/account-brokers.json` (`agent-session.serve-account-brokers.v1`,
mode `0600`) at startup, and removes it when no broker is configured. Owner-run
`account`, `resume`, `restart`, `auto-resume`, `list`, `command`, `refresh` and
`board` adopt the recorded broker for each provider whose broker variable is
unset in the caller's environment. They ignore a record unless it is a private,
owner-owned regular file.

`list`, `command` and the session returned by `refresh` use the record to
determine whether stored account bindings are supported. The local `board`
does the same for its Codex account projection. These commands never run the
recorded broker. With neither a record nor a broker variable, a bound session
still reports `unsupported`.

For Codex `account switch`, the valid serve-recorded broker command takes precedence even when the
caller's broker variable is set, so repair membership is checked against the configured serve roster.
Other commands and Claude retain the caller-first adoption policy. Re-selecting the account already
bound to the current runtime still cancels a queued switch without requiring roster membership.

The per-provider differences are the protocol and what the broker returns.

Per-session account views add `applicable: boolean`. It is false when the
configured launch does not use a broker account, even if a broker exists on
the daemon. These views also return `supported: false` and `state: "unsupported"`
so clients hide account controls and badges. Model names do not decide applicability.

Claude custom `ANTHROPIC_BASE_URL` or direct API/auth-token launch overrides
make accounts inapplicable. For Codex, `--oss` always makes accounts inapplicable.
Otherwise the selected `model_provider` determines applicability.

- The built-in providers `ollama`, `lmstudio`, `amazon-bedrock`,
  `amazon-bedrock-runtime` and `gcp` do not use broker accounts.
- The reserved `openai` provider uses accounts even if an override sets
  `model_providers.openai.requires_openai_auth=false`.
- If launch arguments define the selected custom provider under `model_providers.<id>`,
  accounts apply only with `requires_openai_auth=true`. An omitted key defaults to
  `false`. Unquoted fields such as `-c model_providers.local.name=Local` also
  count as a definition. Naming a custom provider alone leaves accounts applicable because its
  definition may be in `config.toml`, which the daemon does not read.

Ordinary broker backends retain `applicable: true` even if current broker or
runtime support is unavailable; `supported` still reports current control
availability. Repeating the default `https://api.anthropic.com` endpoint preserves applicability unless
direct authentication overrides it. Any retained selected account remains
historical binding metadata; it does not assert applicability to this backend.

Only derived capacity/applicability facts are retained with the exact launch
runtime and launch-configuration digest, refreshed on resume and after initial
profile resolution. Reads reject snapshots after launch arguments, executable,
profile or configured provider-root changes and re-evaluate explicit arguments;
they never adopt a later daemon environment. Explicit inline Claude settings
and Codex configuration overrides remain available for older records. Settings
files and wrapper-internal configuration are not inferred. Endpoint URLs,
configuration paths, credentials and raw environment are not added to public
views. Direct authentication alone does not change the settings directory.

### Codex account broker

The Codex broker speaks `agent-session.codex-auth-broker.v1`, without a `--provider` argument. The daemon
invokes `list`, `resolve`, or a bounded `select` request. `select --strategy current_default` returns the
configured nickname matched by the live default; `select --strategy next_with_capacity --after <nickname>
[--exclude <nickname>]...` walks configured order once and returns only a fresh, network-confirmed usable
account. `list` returns public `accounts`, while `resolve` returns the exact nickname plus
`access_token`, `chatgpt_account_id`, and optional `plan`; tokens are resolved on demand and kept in
memory. The additive list field `selection_strategies` advertises these selectors.

A fresh Codex create with inapplicable accounts skips `current_default` and sends
the initial prompt once at launch. An explicit `account` or `codex_account` returns
HTTP 400 `codex-account-provider-conflict` before any broker call, session creation
or launch.

For applicable providers, automatic selection is best effort. A daemon paired with an
older broker that omits the field, or a broker that cannot list, leaves the new session unbound on the
host login instead of failing the create. An explicit account, an account switch, and a selector failure
after capability is advertised remain fail closed.

### Claude account broker

The Claude broker speaks the provider-neutral
`agent-session.account-broker.v2` contract. Every call passes
`--provider claude` after the verb:

- `list --provider claude --format json` returns
  `accounts: [{account, label?, plan?}]` and `selection_strategies`
  (`current_default` is the only strategy the daemon uses).
- `select --provider claude --strategy current_default --format json`
  returns `account`.
- `materialize --provider claude --account <nickname> --format json` returns
  `account`, which must echo the request, and `config_dir`.
- `history-root --provider claude --account <nickname> --format json` returns
  exactly `schema_version`, `provider`, `account`, `config_dir` and
  `history_scope` (`account` or `shared`) for the existing authoritative account
  directory.

For deleted-source recovery, the explicit account selects the execution
account. Its history may be account-local or a broker-authorized shared store,
including a symlinked projects directory. The scope does not attest which
account originally created a conversation. The broker validates the configured
account-to-directory ownership; it must never return another account's
directory or an unsafe root.

`history-root` is strictly read only: no credential materialization, directory
creation, refresh, default-account change or runtime/helper launch. Unknown
accounts and unavailable or unsafe roots refuse. The consumer checks roster
membership, schema, provider, exact account echo, history scope and directory
safety; the path stays private. An older broker without this verb or its
required scope fails closed with `resume-unsupported` and no fallback.

The CLI projects the scope as optional additive `data.history_scope` in
`cli.agent-session.resume-preflight.v1`. Retained bindings determine that scope
locally without requiring this verb.

Every response also carries `schema_version` and `"provider": "claude"`.

No token ever crosses this broker. `materialize` prepares a per-account Claude
configuration directory and returns only its path. Before any Claude process
runs in it, the daemon requires `config_dir` to be absolute and normalized, a
real directory (not a symlink) owned by the daemon user and not world-writable,
holding a regular, non-symlink `.credentials.json` owned by the same user.
Otherwise it fails with `claude-account-dir-unsafe` and a safe `reason`. A
mismatched nickname is `claude-account-broker-invalid-response`.

- A profile-free interactive Claude create with a custom `ANTHROPIC_BASE_URL`
  skips default selection and uses [private session settings](../runbooks/session-lifecycle.md#local-claude-settings).
  An explicit account still goes through account validation. Combining a valid
  request with a custom endpoint returns `400 local-claude-account-conflict`
  before materialization. Account switches on an isolated session return the
  same error before queuing an intent or stopping the pane. The daemon also
  refuses to apply an existing queued switch to an isolated session.
  Launch profiles retain their configured directory.
- For ordinary creates, an explicit `claude_account` wins; otherwise, when `list` advertises
  `current_default`, the daemon records that account as `default_at_launch`.
  Without a configured broker, an explicit `claude_account` fails with
  `409 claude-account-unsupported`. Unbound launches use the host login by
  default. With [`require_claude_account`](../runbooks/session-lifecycle.md#requiring-a-claude-account)
  enabled, no broker or no advertised default means an unselected create
  returns `422 claude-account-required`. Existing account validation and
  materialization errors retain their own codes.
- Launch: the account is materialized before tmux starts and the provider runs
  with `CLAUDE_CONFIG_DIR=<config_dir>`. The session record keeps a durable
  `agent-session.claude-account-binding.v1` binding (nickname, selection
  source, revision, the runtime it was applied to, and the directory).
- Resume: every resume re-materializes the bound nickname. A bound session
  whose broker is no longer configured fails closed with
  `409 claude-account-unsupported` rather than falling back to the host login.
- Projection: Claude sessions carry an additive `claude_account` object
  (`agent-session.claude-account.v1`: `supported`, `applicable`, `state`
  `bound`/`unbound`/`failed`/`unsupported`, `selected_account`,
  `selection_source`, `revision`, `applied_runtime_id`, optional
  `unanswered_input: [{kind, delivered_at}]`, optional
  `next: {account, revision, state: "queued" | "failed", blocking_reason?, failure_reason?}`). It is omitted for other
  providers and for applicable Claude sessions without binding state on a daemon
  without a Claude broker. Explicitly inapplicable Claude launches retain the
  unsupported view even without a broker or binding state. It never contains the directory path.
- Switch: `PUT /sessions/{id}/account` with `{ "account", "expected_session_incarnation" }` on a Claude
  session durably queues `agent-session.claude-account-next.v1`; requesting the bound account cancels a
  queued intent. A nickname the broker does not list is refused with `claude-account-unknown`. Claude
  Code applies the switch by relaunching. For a running session, the daemon can proceed when the turn
  is `waiting` or authentication quarantine blocks input. First it materializes and validates the new
  account directory. A valid `agent-session.account-broker.v2` inventory without the optional
  `credential_state_v1` capability permits the switch without recording a generation baseline,
  matching ordinary launches. If the broker advertises the capability, complete verified
  publication evidence is required; missing, partial, or invalid evidence refuses before stopping.
  Invalid inventories and broker failures also refuse.

  The turn state is checked again after preflight. A newly busy turn keeps the intent queued unless
  the input guard still reports `auth-quarantined`. When quarantine admits a switch without a
  waiting turn, the CLI and HTTP switch receipts include `admission_reason: "auth_quarantine"`.
  This exception applies only to a different-account intent. Same-account rechecks retain their
  idle and credential checks.

  A refusal returns `claude-account-switch-refused` (HTTP 422, with the broker's `cause` code) before
  anything is stopped or written, so the running session, its binding, and any previously queued intent
  stay unchanged. Otherwise it verifies the stop, launches Claude in the new account directory
  and returns the new `session_incarnation`. The daemon rechecks queued Claude intents every
  two seconds and applies the same admission rules, including the Stop completion quiet window
  for `waiting` turns.

  A switch, plain restart or explicit resume normally restores the same conversation with
  `--resume <session-id>`. Before the first turn, a session created with an explicit ID can
  launch again with `--session-id <same-id>` and its original arguments. This requires both
  a turn-free activity record and a complete check of the outgoing runtime's config directory
  that finds no transcript for that ID. The stored resume identity and conversation lock
  stay the same. This launch has no history to restore, so its timing kind is `initial`.

  An existing transcript, a recorded turn, an unresolved directory, a broken link or an
  incomplete scan keeps `--resume`. A failure to restore history remains visible.

  This explicit switch is independent of auto-resume enablement and recovered auth incidents. An external
  switch reissued while idle applies synchronously. A stopped session retains the intent for its next
  explicit resume. Queued intents expose a path-free `next.blocking_reason`: `turn_busy`,
  `turn_needs_input`, `turn_starting`, `turn_state_unavailable`, `session_stopped`,
  `session_status_unknown`, `self_restart_deferred`, `input_unacknowledged`,
  `background_tasks_running`, or `conversation_switch_unfollowed`. A daemon preflight refusal records the broker's
  cause code there; a refused stop records its error code. The intent and revision remain queued for
  retry, and nothing relaunches until preflight and verified stop succeed.

  A restart drops work that `waiting` does not show, so two reasons hold an idle switch:

  - `input_unacknowledged`: agent-session delivered input to this runtime and no newer turn has started. It
    holds for at most 15 seconds after the delivery, because some input never starts a turn. Text typed
    directly in an attached terminal is not tracked.
  - `background_tasks_running` holds the switch when the latest Stop for a completed or interrupted turn
    reports background tasks (`last_turn.background_tasks_present`), even if it arrives after `idle_prompt`.
    A later Stop reporting no tasks clears the hold. A failed turn, such as one that hit a usage limit,
    does not hold the switch.

  When the 15 seconds end without a turn, a verified stop drops the unanswered input.
  The switch result and account views report it in `unanswered_input`. If the new runtime
  fails to launch, the account view shows the report immediately. Choosing another account
  or cancelling the switch by choosing the original account keeps the report through the
  first successful launch. The following launch clears it. A refused stop adds no report.
  A switch with no unanswered input omits the field.

  The daemon does not resend dropped input. Each entry contains the input-origin `kind`
  and delivery time, never the text. Only input delivered while no turn was open is listed.
  This can include a local command, a draft left in the composer or a failed delivery.

  Repeated broker or stop refusals retry at most once every 30 seconds for an unchanged intent and
  runtime, with a warning only when the refusal reason changes. A new intent revision, changed turn-state
  blocker, or replacement runtime clears that delay. Explicit idle reissues still run immediately. After
  a verified stop, the switch retires the stopped runtime's coordination incarnation (its heartbeat
  writer died with it) before resuming, so the resume is not refused as a live prior incarnation.

  After releasing the launch gate, the switch spends up to two seconds checking the replacement.
  Success requires a new incarnation and advanced generation for the same session, tmux name and
  conversation, with the requested account applied and the intent cleared. Two live observations
  must each match the recorded tmux session, pane and process IDs and report `pane_dead=0` in
  the same sample, with no provider exit. A retained dead pane, timeout or identity mismatch
  cannot establish a safe stop. A confirmed exit during startup leaves the
  [activity phase unknown](activity-stream-v1.md#stopped-claude-runtime) and permits explicit recovery.

  If the resume still fails and the current runtime is proven stopped, the response is
  `claude-account-switch-resume-failed` (HTTP 422) with `details: {id, session_state: "stopped",
  next_account, cause, recovery}`: the next account is retained with `state: "failed"` and
  `failure_reason` carrying the underlying error code. The account projection's state is `failed`, and
  the session's `startup` projection reports `claude-account-switch-resume-failed`, so later Console
  reads expose the failure. `recovery` names the `agent-session resume <id>` command that applies it.
  In-place resume preflights the retained next account again, including a failed intent, and clears it
  only when the account binding is applied. A refused preflight leaves the intent available for retry.

  To abandon the transition instead, `start --agent claude --resume <provider-session-id> --account
  <bound-account>` explicitly selects the original bound account, validates its history and stopped
  writers, and clears the source's pending intent under its record lock before creating the new record.
  Final admission after credential preparation retains the original user selection and rechecks history
  and every source before settling an intent. A refused final admission leaves that intent unchanged.
  Without that explicit account choice, new-record resume reports `resume-account-transition-pending`
  and directs the caller to in-place resume. Resume preflight remains read-only. Conversation locks and
  live-writer checks apply to both recovery choices.

  If replacement cleanup remains live or unverified, the response preserves the original termination or
  rollback error instead of claiming a stopped session. The account attempt is still marked failed with
  that code; startup reports `claude-account-switch-cleanup-incomplete` with `retry_safe: false`; the
  durable startup record retains bounded cleanup state. The local `agent-session account switch` CLI
  shares this path; run from inside the session's own tmux session it only queues, since restarting the
  runtime that hosts it would stop the switch mid-way. Automatic authentication
  failover requires the separate [broker policy preflight](auth-failover-v1.md).
- History: catalog scans attribute each physical transcript once, by its
  canonical path, so an account directory whose `projects/` links to the
  shared `~/.claude/projects` is not counted twice.

## Canonical Codex new-record resume

`start --agent codex --resume PROVIDER_SESSION_ID` uses the shared resume
admission and canonical Codex provider metadata to create a new managed record
for the exact existing conversation. A retained source supplies the original
broker account and provider root; all matching sources must be proven stopped
and agree on account, root and cwd. A requested account cannot switch that
binding. Unknown or unsettled account intent refuses before creation.
With a proven source binding, requested launch arguments that make accounts
inapplicable return `resume-unsupported`. Resume never selects the broker default.

The authenticated read-only target check emits
`cli.agent-session.resume-preflight.v1` with `agent`, `provider_session_id`,
`machine` and nonempty `account` in `data`. If a verified stopped source has
incomplete stop metadata, the check and start also include the bounded
[`stop_gaps` list](../runbooks/session-lifecycle.md). The relay accepts only
recognized, distinct entries. A clean stop omits the field.

The check lists broker accounts and probes app-server capability without preparing
credentials, runtime directories, records, operations or prompts. The shared
resume transport's account field carries the same resolved pin through Console.
Start repeats admission under the conversation and source locks, including after
runtime preparation. Unsupported account/app-server capability and source,
account or history changes refuse with `session_created:false` and
`safe_to_retry:false`. No alternate account, provider, fresh start or reserved
raw-argument recovery path is selected.

Daemon resume creates use the ordinary Codex binding wait and deferred bootstrap
prompt path. Ordinary lineage, role, work references, workspace and title behavior
remain owned by the shared start engine. Disposable real-conversation recall and
ownership acceptance is a separate tester-owned release check.
