# Serve session creation v1

Part of [Serve API v1](serve-api-v1.md). Its scope and shared rules also apply here.

## Session creation

Creation and history resume accept `request_id`, `work_id` and
`lifecycle_managed` as [lifecycle inputs](lifecycle-decisions-v1.md#native-writes).
Use a new operation key for every independent creation and the original key
when retrying after a lost response. Setting `lifecycle_managed` to true opts
in under an unmanaged host default. A request cannot override a managed
default to false. The Start key is a canonical UUIDv7. Console forwards its
`operation_id` as `request_id`. The server generates a UUIDv7 when the key
is absent. Supply one before the call to make a lost reply recoverable.
Provider conversation identifiers are independent.

[Attested Console creation](console-attested-create-v1.md) defines the
separate admission path on `POST /sessions` selected by its dedicated media
type or an attestation header. It requires the machine bearer, a
per-destination attested-create credential and a matching relay binding.

[Console succession stop](console-succession-stop-v1.md) defines the
separate fenced retirement path for an acknowledged regular start.

Console notice launches add optional `notice_kind`, `notice_source`, and
`notice_id` beside the already encoded `prompt`. The target validates matching
metadata before creating a session and does not encode the prompt again.
Omitted notice fields mean an ordinary start. Successful fresh creates return
`session.launch_notice` as `written`, `not-requested`, or `unavailable`, following
the [initial notice contract](session-notices-v1.md). Upgrade the target daemon
before sending notice metadata; the preceding release ignores those fields.

- A create accepts an optional `session_mode`; its values, the host default and
  the refusals are in [session modes](serve-session-modes-v1.md).
- `POST /sessions` normally creates a fresh session from `agent`, optional `cwd`, `title`, `title_state`,
  `id`, `prompt`, `coordination_mode`, and `agent_args`, and `launch_env`. `launch_env` is an optional
  string-to-string object of public non-secret runtime switches, validated against
  `AGENT_SESSION_LAUNCH_ENV_ALLOWLIST` before creation. The default keys and bounds follow the [Public
  launch switches](../runbooks/session-lifecycle.md#public-launch-switches) contract. It is persisted and
  echoed in session views, and applied to the provider process on every runtime launch.

  For Codex, `agent_args` accepts only options and their values, in order.
  Fresh create, `POST /sessions/resume/v1` and `POST /resume-preflight/v1`
  return HTTP 400 with `reserved-agent-arg` for other arguments. The response
  omits the refused input and reports `session_created=false` and
  `safe_to_retry=false`. Use the `resume` field on the versioned resume endpoint.

  Authenticated `POST /sessions/resume/v1` accepts
  `{"agent":"agy","resume":"<provider-conversation-id>"}`. It creates a new
  managed ID and loads the exact conversation once. Optional `account` and
  `cwd` must match the [verified source](agy-provider-design.md#transcript-and-resume).
  Omit prompts, profiles and provider arguments. The unversioned
  `provider_resume_id` import remains unavailable for agy.

  `POST /resume-preflight/v1` checks the same binding without creating a
  session or starting ACP. Its `account` is the bound nickname or JSON
  `null` for the host home. Missing history returns `resume-history-missing`,
  conflicting accounts return `resume-account-mismatch` and inconclusive
  ownership or stop evidence returns `resume-source-unknown`. This includes
  an archive with no known account selection. A named home that becomes
  the host default returns `resume-account-mismatch`. A live
  source or held writer lock returns `resume-source-live` or
  `agy-resume-writer-live`. Launch rechecks admission. Missing ACP load
  support returns `agy-resume-unsupported` and a different conversation
  returns `agy-resume-conversation-mismatch`. A refusal never starts a new
  conversation.

  Unapproved keys return `launch-env-key-refused` (HTTP 400); invalid allowlist configuration returns
  `launch-env-allowlist-invalid` (HTTP 400). `coordination_mode` accepts `advisory`, `enforce`, or `off`
  and defaults to `advisory`. A fresh create may add an advertised `agent_profile`; the id must match the
  supplied base `agent` and be ready when the request arrives. A profile whose summary reports
  `provider_resume_import_supported: true` may also be selected with `provider_resume_id`; discovery is
  then confined to that profile's provider root and never falls back to the daemon process's base root.

  A fresh `{"agent":"agy","account":"sample"}` selects the exact access-only nickname under
  `AGENT_SESSION_AGY_ACCOUNT_ROOT` on the destination. Omit `account` to use the default home.
  `GET /sessions` reports `capabilities.agy_create_account: true` only while `agy_create` is `true` and
  the root is an absolute path; a missing field means unsupported, and the field does not promise that a
  given nickname has a usable login.
  The destination checks `agy usage --json` in the selected home before ACP, for at most 20 seconds.
  A five-hour row marked `disabled` is recognized only if the same model group reports
  exactly zero weekly quota. Missing usage, an unmatched `disabled` row or any other
  unknown row returns `agy-account-usage-unverified`, even in another group.

  With complete grouped usage, a `gemini-` ID uses `Gemini Models`, while `claude-` and
  `gpt-` IDs use `Claude and GPT models`. If the selected group is absent, usage is
  unverified. With no model, an unmapped ID or ungrouped windows, every window counts.
  A weekly or five-hour window at zero in the applicable set returns `agy-account-exhausted`.
  A malformed nickname returns `agy-account-invalid`, a missing or unusable login
  returns `agy-account-unavailable`, and missing or relative roots return
  `agy-account-root-unset` or `agy-account-root-invalid` (all HTTP 422). Credits stay disabled.
  Combining `account` with a provider-specific account returns `invalid-account`. Combining an agy
  account with `provider_resume_id` returns `agy-account-provider-resume-conflict` (both HTTP 400).

  A fresh agy create accepts an optional string `model` with or without `account`, for example
  `{"agent":"agy","account":"sample","model":"example-medium"}`. The explicit ID overrides
  the ambient `AGENT_SESSION_AGY_MODEL`. The daemon records it under that key in `launch_env`
  and applies the usual switch validation. Supplying both explicitly returns HTTP 400
  `launch-env-key-duplicate`. Other providers, imports and resumes reject `model` with
  HTTP 400 `agy-model-unsupported`. Omit the selector and switch to use the ambient model
  or the provider default when the environment is unset.

  The destination uses the same ID for quota admission and startup. The ID must appear in
  the first column of a successful `agy models` listing in the selected home. The ACP model
  option must already match or confirm the set with the exact ID or an advertised family
  ending at a dash boundary. An unknown ID, rejected set, missing echo or mismatched echo
  returns HTTP 422 `agy-model-unverified` before readiness or initial prompt delivery.
  A failed listing with agy's sign-in request returns `agy-not-logged-in`.
  Other listing failures retain `agy-model-unverified`. Neither error includes provider output.

  The server resolves the profile's executable, provider config root, readiness command, and auto-resume
  capability. Callers cannot submit or override those fields.

  On a fresh Codex create, the daemon skips account binding for `--oss` or a `model_provider`
  of `ollama`, `lmstudio`, `amazon-bedrock`, `amazon-bedrock-runtime` or `gcp`.
  It also skips binding when `agent_args` defines the selected custom provider under
  `model_providers.<id>` without `requires_openai_auth=true`. Both quoted and unquoted
  fields count, including `-c model_providers.local.name=Local`. In these cases the daemon
  skips the broker default and passes the initial prompt to launch once. An explicit `account`
  or `codex_account` returns HTTP 400 `codex-account-provider-conflict` before any broker call,
  session creation, or launch.

  The reserved `openai` provider ignores `requires_openai_auth=false`. Naming another custom
  provider without defining it keeps account binding applicable because the daemon does not
  read `config.toml`. For [applicable providers](serve-accounts-v1.md#account-brokers), an
  explicit account must be a valid nickname the broker lists (`invalid-codex-account` or
  `codex-account-unknown`, both HTTP 400, or HTTP 409 `codex-account-unsupported` without a
  broker). The daemon completes any selected account binding before submitting the first prompt.

  Codex prompt submission also waits for the control worker to finish loaded-thread persistence,
  reconnect/resume, and its initial usage wakeup before taking the session-record lock. Control
  registration alone does not establish readiness. Startup failure remains `409
  structured-prompt-unavailable`; the final locked incarnation and account checks still fence submission.
  A fresh, profile-free Claude create may provide `claude_account`; see the [Claude account
  broker](serve-accounts-v1.md#claude-account-broker). Each account field is rejected for another
  provider (`<provider>-account-agent-conflict`) and in provider-import mode
  (`<provider>-account-provider-resume-conflict`).

  Only `claude_account` is also rejected with an `agent_profile` (`claude-account-profile-conflict`),
  intentionally: a Claude launch profile owns the provider config root that an account binding would
  replace, while Codex credentials are injected through the app-server control plane and compose with a
  profile. When `provider_resume_id` is present (alias: `resume_id`), the daemon imports an existing
  Codex or Claude provider conversation instead: it resolves the original cwd from the selected local
  provider history, persists exact `provider_resume` metadata, and starts tmux with the canonical resume
  command.

  A capable Codex import uses the daemon-managed app-server transport so account and auto-resume controls
  remain available; unsupported or explicitly raw Codex runtimes retain the standalone resume fallback.
  In resume-id mode, omit `cwd`, `prompt`, and `agent_args`; invalid, missing, ambiguous, or unsupported
  provider ids return structured errors. Both modes accept public `workspace` and descriptive `origin`;
  see [origin and workspace](session-lineage-work-v2.md#origin-and-workspace) for nullable defaults,
  inheritance, validation, and record preservation.

  Either mode may add `lineage` (who started the session) and `work` (its program and issue references),
  validated and stored as [Session lineage and work v2](session-lineage-work-v2.md#serve-create) defines
  (`lineage-invalid`, `work-ref-invalid`, both HTTP 400). Without `lineage` the
  session is an operator root over HTTP. The response's `session` echoes both. For a serve-managed Codex
  session, including provider imports, `agent-session` probes bounded `codex --version` and `codex
  app-server --help` process groups. App-server transport requires Codex `>= 0.144.1` and advertised Unix
  `--listen` support.

  Exact protocol-attention authority is audited only for Codex `0.144.1`, `0.144.3` and `0.162.1`; other
  transport-compatible versions fall back to hook authority. An eligible CLI is launched as a remote TUI
  over a private short socket below an owned, non-symlinked mode-`0700` runtime root: an absolute
  `XDG_RUNTIME_DIR` when set, otherwise a platform default created mode `0700` (the daemon state
  directory's `run/`, or `/tmp/agent-session-<uid>` when the state directory is too long for a Unix
  socket). The default passes the same validation; otherwise auto mode degrades to the existing raw TUI
  and records the reason in `startup.runtime_fallback`.

  `AGENT_SESSION_CODEX_RUNTIME=raw` forces the fallback and `AGENT_SESSION_CODEX_RUNTIME=app-server`
  requires both the same capability probe and a private Unix socket. Standalone `agent-session start`
  remains raw because no serve daemon owns its control connection. The remote TUI connects through a
  private mode-`0600` WebSocket bridge to the private app-server socket. The bridge forwards frames
  unchanged, observes the exact TUI connection's structured lifecycle metadata through bounded background
  projection, and discards message content after in-memory reduction. Projection loss disables an
  existing claim without interrupting the TUI transport.

  Direct TUI thread/turn creation is launch-fenced against auto-resume before forwarding. A direct turn
  waits up to one second for transient state-lock contention before returning Busy; create-bootstrap and
  sender-owned manual-input gates remain non-blocking, and persistent contention still rejects only that
  request. This keeps an immediate post-interrupt turn from receiving a fatal transient RPC error without
  bypassing lifecycle authorization. Control-plane Enter injection (either a named Enter key or the raw
  CR/LF frame emitted by an attached terminal) already performs the same cancellation while holding the
  lifecycle lock.

  A live proxy advertises this coordination capability with a private, launch-bound, file-locked marker;
  older live proxies reject HTTP submission, while attached input disconnects without mutating
  auto-resume and requires session recreation. Immediately before the submitting tmux operation, the
  sender opens a bounded manual-input section. If ordinary proxy cancellation reports Busy, only a valid
  `turn/start` for the exact bound thread may hold that section's gate while it is forwarded. Gate
  teardown completes before the sender releases the lifecycle lock and removes the marker, preventing
  stale authorization of another lock holder.

  These markers store no prompt, terminal content, or raw thread id; malformed, expired, dead-process,
  and replacement-runtime state fails closed. The visible TUI creates the fresh thread; neither the
  bridge nor the control client synthesizes a shell or model turn. A separate daemon control connection
  reads usage and submits a continuation on that bound thread. Only a mode-`0600` SHA-256 thread binding
  is persisted, so reconnects fail closed on a mismatch and raw thread ids are never stored. The bridge
  remains with the tmux runtime across daemon restarts.

  Runtime paths are namespaced by state and launch identity; delete and launch failure validate and
  remove the app-server socket, bridge socket, and marker paths. A selected account is persisted only as
  nickname, revision, public state (`unsupported`, `unbound`, `pending`, `bound`, or `failed`), and
  applied launch id. New default-account sessions resolve and bind the current global default before
  their first prompt, then project the nickname as both `selected_account` and `effective_account` with
  `selection_source: "default_at_launch"`.

  Explicit and automatic selections use `explicit` and `auto_failover`; historical unbound records remain
  honestly unknown rather than being inferred from the current global default. On daemon reconnect or
  stopped-session resume, the new control connection re-applies that nickname before accepting input.
  Codex `account/chatgptAuthTokens/refresh` with reason `unauthorized` triggers one forced broker refresh
  and the same durable pending/bound transition. If that refresh fails before new credentials reach the
  exact runtime, the daemon restores the prior bound identity at the newer revision so a later provider
  request can retry; a superseding account or runtime change wins instead.

  Initial binding and explicit account-switch failures remain fail closed.
- Session reads include a monotonic `title_revision`. `PATCH /sessions/{id}` may include
  `expected_title_revision`; a stale value returns `409 title-revision-conflict` without changing the title.
  Upgraded clients also send the runtime's random `session_incarnation` as `expected_session_incarnation` and the
  observed title as `expected_session_title`. A different runtime UUID rejects delayed requests aimed at a
  deleted-and-recreated or resumed session with `409 session-incarnation-conflict`; exact title comparison rejects
  changes made by older daemons that do not advance the revision with `409 title-state-conflict`.
  `expected_session_created_at` remains accepted for transitional clients. Omitting these fields preserves
  unconditional updates for backward-compatible clients.
- Session create and PATCH requests may provide `title_state` instead of deriving semantics from the
  rendered title. Its shape is `{ "topic": string|null, "topic_source": "none"|"auto"|"user",
  "references": ["#123"], "activity": string|null }`. A `user` topic is client-owned and stable; an
  `auto` topic may be revised as the session converges; `none` requires a null topic. The daemon
  validates at most two numeric work-item references and renders the compatibility `title` as `<topic and
  references> - <activity>`, or as the only non-empty side when one side is absent. Supplying both fields
  requires an exact canonical match.

  Title-only compatibility writes remain accepted and clear `title_state`, so old clients never leave
  structured provenance attached to an unrelated title. Reads omit stale structured state if an older
  writer changed only the compatibility title. Session and glance responses advertise
  `title_state_supported: true` independently of whether that session already has structured state,
  allowing upgraded clients to migrate title-only records conservatively.

## Active-session capacity refusal

`POST /sessions`, including Console-originated creates and history imports, uses
[host-local admission](../runbooks/session-lifecycle.md#active-session-admission)
at the same atomic persistence boundary as CLI starts. The request cannot
override `admission.json` or evict a session.

When the destination [requires a Claude account](../runbooks/session-lifecycle.md#requiring-a-claude-account),
an unbound create returns HTTP `422` with `error.code` set to
`claude-account-required` and `error.details` containing
`{"session_created":false,"safe_to_retry":false}`. Select an account with
`account` on a fresh Claude request or use a broker that selects
`current_default`. A Console replay preserves the refusal. Submit a new
operation after correcting the selection.

The optional top-level `replaces` string names the exact session ID on the
destination. Omit it for ordinary creation. A non-string (including `null`),
empty string or invalid ID returns HTTP `400` with `invalid-session-id`.
There is no prefix lookup or replacement host selector. An unknown, stopped
or nonlocal ID uses the ordinary limit.

At exactly a positive limit, a create naming an occupied slot can use one
extra slot shared across the state root. Both sessions count until one exits.
The caller owns cutover and closure. The target checks occupancy only.
Console checks the caller's access to the named session.

A capacity refusal returns HTTP `409`. The counts include any extra slot,
so `active_sessions` can exceed `max_active_sessions`. The example below
shows an ordinary refusal at the configured limit.

```json
{
  "schema_version": "cli.agent-session.serve.v1",
  "ok": false,
  "error": {
    "code": "session-capacity-exceeded",
    "message": "session capacity reached (1/1); stop or delete an active session before creating another",
    "details": {
      "max_active_sessions": 1,
      "active_sessions": 1,
      "unknown_sessions": 0,
      "retryable": true,
      "next_action": "wait-for-capacity",
      "recovery": {
        "kind": "wait",
        "condition": "active_sessions_below_limit",
        "safe_to_retry": true
      }
    }
  }
}
```

Clients should branch on the code and numeric details, not match the message.
The failed attempt launches no tmux pane/provider and leaves no partial session
record. Retrying after capacity is released is safe under the existing creation
and idempotency rules. Resuming a stopped record also requires capacity; an
already-active resume retains its slot. Daemon restart does not reset occupancy.
Operators can inspect the read-only `agent-session diagnose --format json`
`data.admission` snapshot without sending a create request.

Console forwarding retains only validated numeric capacity and canonical recovery
fields, discarding upstream free text and extra payload. A proven pre-create
capacity refusal reconciles through the existing operation receipt as
`not_created` with `safe_to_retry: true`; its `failure` contains the typed code
and validated canonical details above. This survives daemon restart and does not
create again. Missing or incomplete capacity details remain ambiguous.
