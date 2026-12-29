# Serve Daemon Operations

This runbook covers safe startup and routine integration of
`agent-session serve`. The daemon exposes the local session control plane over
HTTP and WebSocket while reusing the same lifecycle implementation as the CLI.

## Start safely

Bind to loopback and pass the bearer token on stdin so it does not appear in
process arguments or the daemon environment. In this interactive example the
temporary shell variable must remain unexported:

```bash
read -r -s AGENT_SESSION_SERVE_TOKEN
printf '%s' "$AGENT_SESSION_SERVE_TOKEN" | \
  agent-session serve \
    --bind 127.0.0.1:8781 \
    --token-stdin
unset AGENT_SESSION_SERVE_TOKEN
```

The daemon refuses a non-loopback bind unless `--allow-non-loopback` is
explicitly passed. It controls a remote shell, so the recommended deployment is
an authenticated edge in front of the loopback daemon. Expose the edge, not the
raw serve port.

`--token-stdin` accepts one non-empty token of at most 8192 bytes and conflicts
with `--token`. The CLI still accepts `--token` and `AGENT_SESSION_TOKEN` for
compatibility, but do not use the environment form for a daemon that creates
managed sessions: the current child-launch path can inherit that variable and
thereby grant a provider the machine-operator bearer. Prefer a private
credential source connected to stdin. When no non-empty token is configured,
authenticated endpoints fail closed.

One serve owns a state root for its whole lifetime through an exclusive lock on
`<state-dir>/serve.lock`, taken before any recovery, account fencing, endpoint
publication, or background loop. A second serve on the same canonical root,
including through a symlinked spelling, waits briefly for a restarting
predecessor, then exits `69` with `serve-state-root-owned` and the holder's pid
and bind address. Give a development or test serve its own `--state-dir` or
`AGENT_SESSION_STATE_DIR`; separate roots run side by side.

## Request lines on stderr

Serve logs one line per routed request, including health checks, refusals and
unmatched paths. For example, a refused prompt can produce this line.

```text
method=POST route=/sessions/{id}/prompt/v2 status=401 bytes=134 duration_ms=2
```

The method is one of the standard HTTP methods or `-` for an extension method.
The route is the router's matched template or `-` when unavailable. Request
lines never include raw paths, query strings, headers, credentials or bodies.

For a fixed response, `status` is the HTTP status and `bytes` is the exact body
size (zero for HEAD). Duration runs from routing to response creation in whole
milliseconds. If the request is cancelled before a response exists, the line
shows `status=- bytes=-`. If the handler produces a response despite a
disconnect, the line retains its status and known size.

For an unknown-length event stream, serve logs once when the stream ends or
the client disconnects. It counts body bytes produced up to that point,
including event framing, without assuming the client received them. WebSocket
attach logs once when the socket closes, with the upgrade status and zero HTTP
body bytes. WebSocket messages are excluded. Both durations include the time
the stream was open.

Request handlers enqueue request lines without waiting for the writer. A full
queue, a failed writer or process exit can lose lines. Existing diagnostics
still write synchronously to stderr and can block if the pipe is full.

## Recovery after a host reboot

Before a planned reboot, run `agent-session prepare-shutdown`. It marks each
verified running session with the current boot ID. A stop or close clears the
mark. After acquiring the state root and binding its listener on a later boot,
`serve` recovers marked sessions using the same exact provider resume checks as
`agent-session resume`. Unmarked and expired sessions are skipped.

Serve consumes the mark once, on the first observed boot with a different boot
ID. The mark expires 24 hours after preparation. Boots during which serve
never starts do not count as observations.

Inspect the command's per-session results before rebooting. Recovery runs in
the long-lived serve process. Configure `AGENT_SESSION_TMUX_SCOPE=1` when
runtimes must survive a serve service restart. When a prior-boot heartbeat is
still fresh, recovery waits up to 32 seconds for the existing resume guard.

Quiesce session creation and run the command immediately before reboot; a
session created afterward is not marked. Re-running the command clears a
previous mark if that session can no longer be verified as running.

`prepare-shutdown --format json` returns an envelope whose `data.records`
contains `{ "id": "...", "state": "marked" }` for each marked session, or
`{ "id": "...", "state": "skipped", "reason": "..." }`. Skip reasons are
`stopped`, `prior-boot`, `boot-identity-unverified`, and
`runtime-identity-unverified`. Review every skipped row before reboot. If any
record cannot be processed, the command exits nonzero with
`shutdown-mark-incomplete`; `error.details.records` contains the marked,
skipped, and failed rows, with an error code on each failed row. Resolve every
failure before reboot.

Set `AGENT_SESSION_BOOT_RECOVERY=0` in the serve environment to disable recovery
on that host. Set `AGENT_SESSION_BOOT_RECOVERY_EXCLUDE` to comma-separated exact
session IDs to opt out individual sessions. Restart serve to apply either
setting. Quota auto-resume is independent of boot recovery.

`list --format json` and the board show the latest recovery receipt: `resumed`,
`skipped` with its reason, or `failed` with a typed error code. The shapes are
`{"state":"resumed"}`, `{"state":"skipped","reason":"..."}`, and
`{"state":"failed","error":{"code":"..."}}`. Skip reasons are
`no-shutdown-intent`, `shutdown-intent-unverified`,
`shutdown-intent-expired`, `host-opt-out`, `session-opt-out`, and
`resume-metadata-missing`.

Recovery always opens the bound conversation. If the provider showed another one
before the shutdown, the `resumed` receipt in `list --format json` also carries
`conversation_not_opened`, and `list` prints a warning. Both name the command
that opens the other conversation. See
[the session view](../specs/serve-observation-v1.md#health-and-session-projections).
The board does not carry this part.

Failure codes come from the existing resume path. `recovery-interrupted` means
the one-shot mark was consumed before recovery completed. Inspect the session
and use manual `resume` where appropriate.

## Authentication boundaries

| Endpoint class | Authentication and exposure |
| --- | --- |
| `GET /healthz` | Open on the bind address; health metadata only. |
| `GET /sessions` | Open; may include working directories and recent prompt previews. |
| `GET /usage` | Open; returns provider usage projections. |
| `GET /sessions/{id}/glance` | Open; returns recent live pane content. |
| `GET /sessions/{id}/buffer` | Open; returns the tmux server's latest global clipboard buffer after only checking that the session exists. |
| `GET /sessions/{id}/auto-resume` | Open; returns that session's auto-resume state. |
| Path-bearing reads, account inventory, activity stream, writes, and WebSocket attach | Bearer token. |
| Public coordination and broker reads | Bearer token. |
| Session board reads (`GET /board/v1`, `GET /board/closed/v1`) | Bearer token, and only when started with `--board` or `AGENT_SESSION_BOARD=1`; otherwise `board-disabled` (HTTP 404). Returns home-relative working directories and the machine identity. |
| Session board relay (`GET /sessions/{id}/board/v1`) | The current session capability as `Authorization: Bearer`, and only with the board enabled. Forwards the query to the federation aggregator with the relay token; `board-relay-disabled` (HTTP 409) without federation. |
| Companion inbox submission (`POST /coordination/companion/messages/v1`) | The current session capability as `Authorization: Bearer`, from a direct loopback peer. |
| Session-owner coordination and mailbox mutations | Bearer token plus `X-Agent-Session-Capability`. |
| `POST /activity/hook/v1` provider hook ingress | `X-Agent-Session-Capability` only, from a direct loopback peer. |

Loopback prevents remote network access; it does not authenticate local
processes or users. Run the raw daemon only on a trusted single-user host or
behind a local access-control boundary that prevents untrusted same-host
principals from reaching the port. Any local caller that can connect can read
the open prompt, pane, path, usage, clipboard, and auto-resume projections.

The bearer token is machine-operator authority. The session capability is
per-incarnation owner authority. Session IDs and other request selectors do not
replace either credential.

Browser WebSocket clients cannot set an `Authorization` header. The edge must
proxy the attach and inject the bearer server-side; never put the token in a
WebSocket URL or query string.

## Prompt preview lifecycle

`GET /sessions` may return a running Codex or Claude session's `last_prompt`
only when the record carries an exact provider resume identity and the matching
regular transcript can be validated. On first discovery the daemon establishes
an append offset, queues an at-most-64-MiB cold recovery outside the list-response
path, then retains only the latest bounded preview in process memory. Recovery is
single-flight per session and daemon-wide concurrency-bounded. Later list
requests validate continuity and consume up to sixteen 64-KiB warm append chunks.
Remaining backlog is consumed in the background without repeating the cold scan.

The daemon also advertises `capabilities.last_message: true`. Its optional
`last_message` is `{ role: "user" | "assistant", text, submitted_at?, truncated }`,
using the same tracker, text caps, control-character filtering, and image-wrapper
hygiene as `last_prompt`. It reports the latest eligible user or assistant text;
Claude input queued during a running turn updates both previews immediately.
There is no separate message state. When absent, clients can use `last_prompt`.

The preview cache is not daemon state: it is never written to the session
record, logs, or diagnostics, and a daemon restart reconstructs it from the
provider transcript. Eligible running sessions report `last_prompt_state`:

- `current` means the exact tracker is caught up. A missing `last_prompt` in
  this state authoritatively means no eligible user prompt exists.
- `pending` means exact discovery, cold recovery, or append catch-up is in
  progress. The preview stays omitted rather than exposing a stale cached
  prompt.
- `unavailable` means no exact source can currently be used or continuity was
  invalidated. The preview stays omitted and the old cached value cannot cross
  the API boundary. After invalidation it remains visible to every caller until
  one response can expose an authoritative `current` projection.

Eligible states also carry the opaque response-only
`last_prompt_continuity` token. It rotates when exact transcript continuity is
lost and on a daemon restart, so a consumer that missed an intermediate
`unavailable` response cannot re-display a preview from the prior source. The
token is 16-128 URL-safe ASCII characters and contains no prompt, path, provider
session id, or runtime identifier.

Transcript rotation, truncation, replacement, or identity drift clears the
cached value and requires exact rediscovery. Stable admission at the registry
bound prevents overflow sessions from repeatedly evicting warm recovery state.
A missing provider resume identity makes the session ineligible, so both state
and preview remain intentionally omitted rather than authorizing a likely
transcript scan.

Because `GET /sessions` is open on the loopback bind, treat prompt previews as
sensitive local-user data. Aggregate health checks should count preview presence
by provider without printing prompt text, session ids, resume ids, or transcript
paths.

Session-list coordination summaries read an observational registry snapshot.
They do not renew claims or operation leases, and filesystem-backed conflict
checks run after the registry lock is released. Registry maintenance remains on
the mutating coordination paths.

## Create a session

`POST /sessions` accepts JSON. For example:

```json
{
  "agent": "codex",
  "cwd": "/workspace/example",
  "title": "Review the API",
  "prompt": "Inspect the current change",
  "coordination_mode": "advisory",
  "agent_args": []
}
```

The required field is `agent`. Fresh creation may also use `cwd`, `title`,
`title_state`, `id`, `prompt`, `coordination_mode`, `agent_args`, an advertised
`agent_profile`, and—for supported fresh Codex sessions—`codex_account`, or—for
profile-free fresh Claude sessions—`claude_account`.
`coordination_mode` accepts `advisory`, `enforce`, or `off` and defaults to
`advisory`.

A fresh Codex app-server session acquires its durable resume identity after
the TUI attachment matches a loaded thread on that runtime. If the binding
cannot be verified, guarded input remains unavailable with a typed refusal.
The session's working directory and provider history do not establish this
binding.

Provider import uses `provider_resume_id` (compatibility alias: `resume_id`).
When `agent_profile` is omitted, discovery uses the daemon's default provider
history. When a profile is selected, it must advertise import support and
discovery is confined to that profile's provider root. In either import mode,
omit `cwd`, `prompt`, `agent_args`, `codex_account`, and `claude_account`; the daemon resolves the
original working directory and exact provider metadata from the selected
history source. A capable Codex import uses the same daemon-managed app-server
runtime as a fresh Codex session, preserving account and auto-resume controls;
an unsupported or explicitly raw Codex runtime keeps the standalone resume
fallback.

The server owns executable paths, provider configuration roots, readiness
commands, and auto-resume capability. Clients select only advertised safe IDs
and cannot override those private fields.

### Codex session configuration

Managed Codex sessions start a session-owned `codex app-server` child and a
visible TUI connected through a private proxy with `--remote`. The two
processes inherit the same configuration root. Explicit `agent_args`
configuration flags now reach both processes: `-c key=value`, `--config
key=value`, their attached forms (`-ckey=value`, `--config=key=value`), and
`--enable` / `--disable` feature flags. Codex parses the TOML values and applies
its normal precedence and managed requirements.

For a local TUI without a session-owned app-server, `agent-session` checks
`codex --help` at each launch, including resume and restart. If the CLI advertises
`--no-daemon`, the launcher passes it once so shell commands inherit the current
session's identity. If the probe cannot confirm support, the launcher preserves
the arguments and warns on stderr that the session may share a daemon.
An explicit `--remote` skips this probe. The session-owned proxy also omits a
caller-supplied `--no-daemon` because Codex rejects it with `--remote`.

Codex `agent_args` accepts only options and their values. Use one array element
per token. Only known value-taking options accept separate values. For unknown
options, use a flag or `--name=value`. Use `resume` on the versioned resume
endpoint to resume a conversation.

For example, a create request can supply
`"agent_args": ["-c", "model_auto_compact_token_limit=40000"]`. The server
resolves that session's compaction limit without editing a shared config file.
Other explicit configuration, including `model_context_window`,
`model_provider`, and dotted `model_providers` entries, follows the same path.
Runtime recreation reapplies the stored arguments; a default session receives
no overrides from a neighboring session. Existing live runtimes keep their
startup configuration until recreated.

The remote TUI forwards model/provider, service tier, approval/sandbox choices,
and selected reasoning, permission, environment, and feature settings through
the thread API. It does not forward every local setting: in Codex 0.160.0,
compaction limits and context windows require the server configuration above.
The protocol accepts a per-thread `config` map, but the launcher uses native
server flags to preserve Codex's parser and the existing child lifecycle.

Codex TUI `--profile` selects a configuration profile for the TUI; it does not
select that profile for the app-server. Use explicit `-c` values for
server-resolved settings. An agent-session launch profile can instead select a
server-owned configuration root for both processes. Console clients must
preserve `agent_args` in the create request: a client that discards arguments
when selecting a launch profile must put the settings in that profile's
configuration root or launcher.
Plain local CLI starts that use the raw TUI already apply `-c` directly;
`start --via-console` uses the managed path described here.

## Use the control plane

The main endpoint groups are:

- session inventory, glance, usage, work-directory discovery, and activity
  stream;
- session create, title update, send, prompt, resume, account selection,
  auto-resume, attachment upload, and delete;
- WebSocket PTY attach;
- raw work-context, broker recovery, and mailbox operations.

Ordinary JSON HTTP responses use the `cli.agent-session.serve.v1` envelope.
Successful responses include the machine identity in `data.machine`, selected
by `--machine`, `AGENT_SESSION_MACHINE`, `--host`, or the hostname fallback;
current error envelopes omit it. The activity SSE stream and WebSocket attach
use their own streaming protocols rather than that JSON envelope.

Attachment upload is a raw binary stream. The daemon defaults to a 1 GiB
per-file ceiling and writes request chunks to a private temporary file before
syncing and atomically publishing the final attachment. Set
`AGENT_SESSION_MAX_ATTACHMENT_BYTES` before startup to an integer from 1 byte
through 16 GiB when a deployment needs a different bound. A rejected,
disconnected, or failed request never returns an attachment path and removes
its temporary file.

Use `POST /sessions/{id}/prompt/v2` when a client needs a cross-version fence.
It requires both exact prompt text and the expected session incarnation,
rejects unknown fields, and is absent from older daemons. A replaced runtime
returns `409 session-incarnation-conflict` before provider dispatch.

### Report provider hooks without state-directory writes

A provider whose file sandbox makes the state directory read-only can still
report turn activity. Append `--via http` to each hook command, for example
`agent-session activity hook --agent dsh --event pre_llm_call --via http`.
The hook then posts the same payload to the daemon's loopback
`POST /activity/hook/v1`, authenticated by the session capability that the
managed runtime already exports through `AGENT_SESSION_CAPABILITY_FILE`.

The sandbox must still allow the hook to read that capability file and
`<state-dir>/coordination/daemon-endpoint.json`, and to connect to the
daemon's loopback port. The daemon must be running: a hook that cannot reach
it is dropped silently, whereas the default `--via file` transport works
without a daemon. To diagnose, compare `agent-session activity status <id>`
before and after a turn; ingestion failures still appear in
`activity doctor`, because the daemon records them. The full contract is in
[Activity stream v1](../specs/activity-stream-v1.md#provider-hook-ingress).

### Recover a locally busy Codex prompt

A resumed Codex TUI can remain visible while ordinary terminal submission is
rejected by the local app-server proxy with JSON-RPC code `-32001` and
`agent-session state is busy; retry the request`. Current proxies preserve that
stable code and message and add `error.data.reason`, a closed-vocabulary reason
that contains no prompt, account, path, thread, session, or credential values.
For example, `account_not_ready` means the proxy could not validate the durable
binding for its exact runtime; `turn_gate_busy` and `turn_already_pending` mean
serialization is still occupied; `manual_marker_*` reasons identify a stale or
mismatched Agent Console sender authority. Repeating Enter or replaying the same
terminal bytes does not repair that control state and can make prompt delivery
ambiguous.

A managed account that is already durably `bound` to the exact runtime remains
valid inside a detached tmux scope even though that scope intentionally does
not inherit the daemon's credential-broker command. The broker remains required
for binding and account mutation; it is not required to re-authorize each TUI
turn after the binding has been applied.

The busy response alone does not prove that the continuation was rejected
before provider delivery: the proxy can return the same response while an
earlier request is already pending. First refresh the session and inspect its
provider-visible activity/output. If a turn is in progress, the continuation
appears accepted, or non-delivery cannot be established, wait and observe; do
not send the continuation again.

Only after confirming that the continuation was not accepted and no provider
turn remains in progress, use the authenticated edge or another trusted
loopback client to read the session's current `session_incarnation`, then
submit the continuation through the fenced route exactly once:

```json
{
  "text": "Continue from the current task.",
  "expected_session_incarnation": "CURRENT_SESSION_INCARNATION"
}
```

Send that body to `POST /sessions/SESSION_ID/prompt/v2`. Success returns
`submitted: true` and the same incarnation; a Claude prompt queued behind a
running turn also returns `queued: true` and must not be resent. A `409
session-incarnation-conflict` means the runtime was replaced; refresh the
session list and decide against the new incarnation instead of removing the
fence. Any outcome-unknown transport failure requires observation before a
retry. The incarnation fence prevents submission to a replacement runtime; it
does not deduplicate two submissions within the same incarnation. This
procedure is for a provider-ready Codex control channel; it does not turn an
unsupported raw TUI into a structured-prompt target.

For durable client outboxes, persist a client-generated `request_id` before
POST and add `require_idle: true` when delivery must wait for an idle provider
and empty composer. Reconcile the exact attempt through authenticated
`GET /sessions/SESSION_ID/prompt/v2/receipts/REQUEST_ID?expected_session_incarnation=INCARNATION`.

Queue consumers use the per-session reply-delivery capability and
`idle_ready_boundary` from the daemon list, then forward the exact token as
`expected_idle_ready_boundary` on the keyed guarded POST. Check the receipt
outcome and recover an uncertain attempt with that same request ID.
See the [idle-ready boundary contract](../specs/serve-prompt-v1.md#idle-ready-boundary).

Successful POSTs include `data.receipt`; errors include
`error.details.receipt` when a claim was created. Lookup returns
`data.receipt` for submitted, refused and unknown outcomes. Verify the session,
incarnation and request ID against the persisted attempt.
For Claude, lookup can upgrade an unknown receipt to `transcript_match` when
the original conversation contains a complete matching turn after the durable
dispatch baseline. The history row then includes the receipt's `prompt_request`
association.

A stored `busy` refusal proves no delivery and stays refused under that key.
After refreshing state, use a new attempt ID for the same outbox item.
An unknown attempt retains its key. Use receipt lookup or
`POST /sessions/SESSION_ID/prompt/v2/REQUEST_ID/settle?expected_session_incarnation=INCARNATION`
with write authorization. A Claude recovery may submit the original owned
composer once. A persisted `refused prompt-not-delivered` permits a new
attempt. An unknown receipt or an absent key leaves an uncertain attempt open.

Receipts remain for the session lifetime and survive daemon restart and runtime
replacement. Explicit session deletion removes them. See
the [v2 receipt contract](../specs/serve-api-v1.md) for full JSON shapes and
storage/error semantics.

For work coordination, consult [Work coordination](work-coordination.md).
High-level self-targeting CLI operations such as `work-context set` do not have
HTTP convenience routes; the daemon exposes the raw v1 operations documented
in the [coordination route matrix](../specs/session-coordination-v1.md#http-coverage).

## Recover sessions after a host reboot

A host reboot ends tmux runtimes but retains session and provider History.
Recognized missing-server/socket diagnostics are stopped evidence in inventory,
maintenance and exact-target verification; permission failures, timeouts and
unrecognized output remain unknown.

New macOS runtimes persist the kernel boot UUID with their private identity.
A verified prior boot allows deletion or exact provider resume without probing
or signaling numeric tmux/PID IDs reused in the current boot. Resume rotates
incarnation and generation while preserving provider identity, cwd and managed
account selection. This evidence does not grant authority over a current-boot
runtime or bypass ordinary maintenance checks.

Older records without boot evidence may still fail coordination recovery.
When the exact managed tmux target is absent and no safe runtime boundary can
be established, maintenance v2 advertises **Remove from Console only**. That
confirmed action stops nothing; provider History remains available for a new
managed resume. Do not manually rewrite boot evidence or kill a global tmux
server to clear a card.

Acceptance must exercise disposable sessions through deletion and resume, then
verify a successful provider continuation and retained history/account. A
visible TUI/input prompt or healthy daemon alone does not prove writability.

## Keep sessions alive across daemon restarts

By default, a child tmux server shares the caller's cgroup. Under systemd this
can allow a service restart to kill live sessions. Set
`AGENT_SESSION_TMUX_SCOPE=1` to request a transient systemd user scope for the
tmux server:

```bash
AGENT_SESSION_TMUX_SCOPE=1 agent-session serve ...
```

When a user systemd manager or `systemd-run` is unavailable, the daemon falls
back to direct tmux launch. Pair the isolated scope with `KillMode=process` on
the serve service for defense in depth.

The scope passes tmux its arguments verbatim. On systemd 254 or newer the
daemon adds `--expand-environment=no`, because newer `systemd-run` otherwise
expands `${VAR}` and `$$` in scope command arguments.

### Restart after a binary upgrade

A package-manager upgrade replaces or removes the installed `agent-session`
while serve is still running, which would leave new session launches unable to
exec their helper. When `AGENT_SESSION_TMUX_SCOPE` is enabled, serve records the
device and inode of its own executable at startup, resolving a linked
invocation path such as a Homebrew `bin/` link to the release file, and checks
it once per second. When that file is replaced or removed, or the invocation
link is repointed at another release while the old one stays installed, serve
logs `serve-binary-replaced` to stderr, stops accepting connections, gives
in-flight HTTP requests and streams up to 10 seconds to finish, and exits `75`
(`EX_TEMPFAIL`). Serve itself kills no tmux session; the scoped panes survive
exactly as they do across a manual restart.

The invocation link is watched on macOS and Linux, for a start by absolute path,
by relative path, or by bare name through `PATH`. On Linux, serve takes that path
from its `argv[0]` and uses it only when it leads to the running executable. If it
does not, or if serve was started directly from a versioned path, serve watches
only the executable file: a repointed link is then not noticed, and serve needs a
manual restart after an upgrade that keeps the old release.

Without the tmux scope, sessions share the service cgroup, and a supervisor
cleaning up the exited service would kill them. Serve therefore does not watch
its binary unless the scope is enabled; an unscoped serve keeps running on the
replaced binary until it is restarted deliberately.

The supervisor must restart on that non-zero exit:

- systemd: `Restart=on-failure` (or `Restart=always`), together with
  `KillMode=process` and `AGENT_SESSION_TMUX_SCOPE=1` as above.
- launchd: `KeepAlive` set to `true`, or a `KeepAlive` dictionary with
  `SuccessfulExit` set to `false`.

A scoped deployment that restarts serve itself can opt out with
`AGENT_SESSION_SERVE_EXIT_ON_BINARY_CHANGE=0`; serve then keeps running on the
replaced binary.

At startup, historical session records may remain even when tmux has no server
or live sessions. A recognized tmux missing-server diagnostic is an
authoritative empty live-session snapshot, so the Codex account reconnect fence
does not block the HTTP listener. Executable failures, permission errors,
and unrecognized non-success diagnostics remain unavailable and keep the fence
fail-closed.

## Optional integrations

- `AGENT_SESSION_CODEX_ACCOUNT_BROKER` and
  `AGENT_SESSION_CLAUDE_ACCOUNT_BROKER` (or the `[codex_account_broker]` and
  `[claude_account_broker]` config tables): JSON argv arrays for bounded host
  account brokers. Both run with the same bounds and fail closed; see
  [Account brokers](../specs/serve-api-v1.md#account-brokers). Each provider
  differs only in what its broker returns:
  - Codex (`agent-session.codex-auth-broker.v1`) resolves credentials that stay
    in daemon memory and are never projected into session documents or HTTP
    responses.
  - Claude (`agent-session.account-broker.v2`) materializes a per-account
    `CLAUDE_CONFIG_DIR` and returns only the directory path; no token crosses
    it. Bound sessions resume only while it stays configured.

  `GET /sessions` advertises each configured broker as
  `capabilities.codex_account_switch` / `capabilities.claude_account_switch`.
- `AGENT_SESSION_LAUNCH_PROFILES`: JSON array of server-owned launch profiles.
  Only profiles whose executable, optional provider root, and readiness probe
  pass are advertised. Only Codex and Claude profiles are supported. Retired
  DSH profiles are rejected with an actionable configuration error and must be
  removed before starting the daemon. Retained DSH session records can be read,
  but resume refuses them with an unsupported-profile error.
- `AGENT_SESSION_CODEX_RUNTIME=raw|app-server`: force the Codex runtime choice.
  The default probes the installed CLI and degrades to raw TUI when the audited
  app-server capability or a private runtime directory is unavailable. See
  [Codex runtime directory](#codex-runtime-directory).
- `AGENT_SESSION_USAGE_TIMEOUT_MS`: bounds provider usage collection.

The broker, launch profiles, retitle provider, and extra `PATH` entries can
instead come from one [configuration file](#configuration-file).

## Codex runtime directory

The Codex app-server runtime listens on a private Unix socket. Serve places it
below an absolute `XDG_RUNTIME_DIR` when one is set. A launchd job on macOS, or
a system service, has no such variable, so serve derives a per-user root
instead:

1. `<state-dir>/run`, when the socket path fits the Unix socket budget. This
   is persistent and outside system temp-file cleanup.
2. Otherwise `/tmp/agent-session-<uid>`, a short fallback for a long state
   directory. System temp cleanup may prune idle regular files there, so a
   deployment with long-lived sessions should shorten the state directory or
   set a short private `XDG_RUNTIME_DIR` instead.

The derived root is created mode `0700` and must be owned by the serving user,
not a symlink, and not group- or world-accessible, which is the same check
applied to `XDG_RUNTIME_DIR`. A deployment no longer needs to create the
directory or export `AGENT_SESSION_CODEX_RUNTIME=app-server` by hand.

A downgrade to the raw tmux runtime in automatic mode is never silent:

- `GET /codex/accounts` readiness reports `supported: false` with a stable
  `reason_code`, such as `codex-app-server-runtime-dir-unsafe`.
- Each affected session's `startup.runtime_fallback` carries the allowlisted
  reason, as listed in [Serve API v1](../specs/serve-api-v1.md).

To recover, fix the reported directory's owner or mode (`chmod 700`), or point
`XDG_RUNTIME_DIR` at a short private directory, then recreate the affected
sessions. Each new session resolves the directory again, so serve itself does
not need a restart unless its environment changed.

## Configuration file

`agent-session serve --config <file>` reads one versioned document instead of
the JSON-in-environment values above. The extension selects the syntax:
`.toml` or `.json`, with identical structure. The file is at most 256 KiB.

```toml
schema_version = "agent-session.serve-config.v1"
stale_draft_seconds = 600
unresponsive_seconds = 4

[path]
append = ["/opt/tools/bin"]

[codex_account_broker]
argv = ["/absolute/path/to/broker"]

[claude_account_broker]
argv = ["/absolute/path/to/claude-broker"]

[auto_resume]
default_enabled = true
default_recovery_policy = "wait_for_reset"

[retitle]
provider = "openai_compatible"
base_url = "http://127.0.0.1:1237/v1"
model = "example-model"
api_key_env = "EXAMPLE_API_KEY"

[retitle.context]
max_chars = 12000

[[launch_profiles]]
id = "claude-workbench"
label = "Claude"
agent = "claude"
agent_bin = "/absolute/path/to/claude"
```

Each table uses the fields and bounds of the value it replaces:
`launch_profiles` entries are the objects of `AGENT_SESSION_LAUNCH_PROFILES`,
`retitle` is the object described in
[Session retitle v2](../specs/session-retitle-v2.md#provider-configuration),
and `codex_account_broker.argv` / `claude_account_broker.argv` are the argv
arrays of `AGENT_SESSION_CODEX_ACCOUNT_BROKER` /
`AGENT_SESSION_CLAUDE_ACCOUNT_BROKER`. `path.append` holds at most 16 absolute
directories without `:` or control characters. Every table is optional; only
`schema_version` is required. An unknown key is an error rather than ignored.

`auto_resume.default_enabled` is a boolean that opts every session created or
imported through `POST /sessions` into auto-resume (see
[Serve API v1](../specs/serve-api-v1.md)). `auto_resume.default_recovery_policy`
is `wait_for_reset` (the default) or `next_account_then_resume` and is accepted
only with `default_enabled = true`.

Validate a document, together with the environment it will merge with, without
starting the daemon:

```bash
agent-session serve --config serve.toml --check --format json
```

`--check` exits before token resolution, state-root ownership, or any network
bind. On success it prints a `cli.agent-session.serve-config.v1` envelope that
names each input's source (`none`, `file`, `environment`, or `merged`), the
effective launch-profile ids, the number of configured `path.append` entries
(`data.path.append`, counted before inherited duplicates are skipped), and a
warning for every file value the environment overrides or shadows. It never
prints paths or values. The launch-profile readiness probe still runs only when
serve starts.

### Precedence

A non-empty environment variable takes precedence over the file. An empty or
whitespace-only variable counts as unset, as it does without a config file.

| Environment variable | Config key | When both are set |
| --- | --- | --- |
| `AGENT_SESSION_LAUNCH_PROFILES` | `[[launch_profiles]]` | Merged: environment entries first, then file entries in order. The first entry for an id wins; a later file entry with the same id is dropped with a warning. The merged list must stay within 16 profiles. |
| `AGENT_SESSION_RETITLE_CONFIG` | `[retitle]` | The environment value replaces the whole table, with a warning. |
| `AGENT_SESSION_CODEX_ACCOUNT_BROKER` | `[codex_account_broker] argv` | The environment value replaces the whole table, with a warning. |
| `AGENT_SESSION_CLAUDE_ACCOUNT_BROKER` | `[claude_account_broker] argv` | The environment value replaces the whole table, with a warning. |
| `AGENT_SESSION_AUTO_RESUME_DEFAULT_POLICY` | `[auto_resume]` | The environment value (`wait_for_reset` or `next_account_then_resume`; anything else leaves the default off) replaces the whole table, with a warning. |
| `AGENT_SESSION_STALE_DRAFT_SECONDS` | `stale_draft_seconds` | Unsigned seconds; environment wins with a warning. Default 600; 0 disables [stale-draft fallback](../specs/stale-drafts-v1.md). |
| `AGENT_SESSION_UNRESPONSIVE_SECONDS` | `unresponsive_seconds` | Positive integer seconds; environment wins with a warning. Default 4, matching the existing submit observation budget. See [unresponsive pane observation](../specs/stale-drafts-v1.md#unresponsive-pane-observation). |
| `PATH` (a launcher's appended entries) | `[path] append` | File entries are appended after the inherited `PATH`, never before it; entries already present are skipped. |

The ordered, first-id-wins launch-profile merge is the same one a launcher
performs when it concatenates several profile sources into
`AGENT_SESSION_LAUNCH_PROFILES`. File entries are validated strictly: duplicate
ids inside the file are an error rather than a dropped entry. An unavailable
profile executable is still not an error; the readiness probe simply does not
advertise that profile.

Serve applies the resolved values to its own environment before it starts any
thread, exactly as a launcher that exported them would. Managed sessions
therefore inherit the same `PATH` and variables they inherit today.

### Secrets

The schema has no field that holds a secret value. Credentials are referenced
by environment variable name, as in `retitle.api_key_env`. A credential-shaped
key is refused anywhere in the document, including inside `retitle.extra_body`.
Such a key contains `secret`, `password`, `passwd`, `apikey`, `credential`,
`bearer`, or `authorization`, or a pair such as `api_key`, `private_key`, or
`secret_key`, or ends in `token`. A key such as `stop_token_ids` only mentions
tokens and is accepted. A schema field such as `api_key_env` is a
reference and is accepted, but inside `extra_body` every key is sent to the
provider verbatim, so a `*_env` or `*_file` suffix does not excuse a credential
there. Supply an `extra_body` parameter whose name is credential-shaped through
`AGENT_SESSION_RETITLE_CONFIG` instead. Keep the serve bearer on
`--token-stdin` as described in [Start safely](#start-safely).

### Errors

A rejected document exits `64` before serving. With `--format json` the failure
is a `cli.agent-session.serve-config.v1` envelope; in text form it is one
`error: <code>: <message>` line on stderr. Messages and `error.details` name
the offending key (for example `launch_profiles[1].id` or `path.append[0]`) and
its `source` (`file` or `environment`), never the file location or a value.

| Code | Meaning |
| --- | --- |
| `serve-config-unreadable` | The file is missing, unreadable, or not a regular file (`details.reason`). |
| `serve-config-unsupported-format` | The extension is not `.toml` or `.json`. |
| `serve-config-too-large` | The file exceeds 256 KiB. |
| `serve-config-parse-failed` | Invalid TOML, JSON, or UTF-8; `details` carries only the line and column. |
| `serve-config-unsupported-version` | `schema_version` is missing or not `agent-session.serve-config.v1`. |
| `serve-config-unknown-key` | A key the schema does not define. |
| `serve-config-invalid-value` | A value outside the field's type or bounds, including an invalid `AGENT_SESSION_LAUNCH_PROFILES` it must merge with. |
| `serve-config-inline-secret` | A credential-shaped key holds an inline value. |

## Operational checks

1. Confirm `GET /healthz` succeeds on loopback.
2. Confirm unauthenticated writes and attach fail.
3. Confirm authenticated `GET /sessions` reports the expected machine and
   capability projection.
4. Create a disposable advisory session with JSON `coordination_mode`.
5. Verify list/glance, prompt or send, and delete through the edge.
6. If coordination is integrated, separately verify operator-only reads and
   bearer-plus-capability owner mutations.
7. Restart the daemon and confirm expected tmux survival before relying on the
   service configuration.

The normative endpoint surface is in [Serve API v1](../specs/serve-api-v1.md).
Wire-level activity, coordination, turn-state, and maintenance contracts are
indexed in the crate [documentation map](../README.md).

## Console resume-move

A destination can advertise `data.capabilities.resume_move_start_v1` on
`GET /sessions` after a daemon restart with relay ingress and the native
resume-move host and verifier configured. The edge uses both the machine
bearer and relay ingress token for the move start and read-only status routes.
Restart the origin daemon with federation configured. From a managed caller,
use `start --via-console --resume PROVIDER_SESSION_ID --move-id MOVE_ID` with
an explicit `--machine`, `--account`, and absolute destination `--cwd`. The
origin and relay discovery routes and the destination capability must all
advertise v1. The CLI reports `resume-move-unavailable` if a first submission
cannot use the route. Routed `--check-resume` is refused.

For `resume-move-outcome-unknown`, repeat the same start from the same
managed incarnation. The origin retains the original request for read-only
reconciliation through the relay. A replacement incarnation uses native
`resume-move status` at the destination. See
[Console resume-move transport](../specs/console-resume-move-transport-v1.md).

The origin keeps its fences per authenticated caller session ID. A caller may
hold at most 8 unresolved moves, 128 retained moves and 32 operation-ID
bindings (the oldest of its own is evicted first); a terminal move keeps
only its digest fence and validated reply. Past a limit a first submission
returns `resume-move-state-unavailable` without forwarding. Repeats of an
existing move are never limited, and other callers are unaffected. The origin
refuses an operation ID dated more than an hour ahead with `resume-unsupported`.

## Companion inbox producer

`agent-session message send-companion --body-file PATH` uses the same
daemon-private federation configuration as cross-host mailbox delivery.
`POST /coordination/companion/messages/v1` takes the current session capability
as `Authorization: Bearer` over direct loopback. The daemon validates the
capability against the current session incarnation and sends
`POST /api/coordination/prompter/v1/messages` with the outbound relay bearer.
The relay derives the source machine from that bearer and resolves the owner
and destination through the source grant.

Check the companion inbox before submitting again after
`companion-submit-ambiguous`. The daemon performs a single relay attempt and
returns a receipt only when it receives a valid HTTP 201 response with
`data.id`. See [Companion inbox submission](../specs/coordination-interface-v1.md#companion-inbox-submission)
for input limits and exit codes.

## Cross-host mailbox configuration

Set these daemon-private values together:

- `AGENT_SESSION_RELAY_URL`: the Console edge origin (HTTPS; loopback HTTP allowed for isolated fixtures).
- `AGENT_SESSION_RELAY_TOKEN`: this machine's dedicated outbound relay bearer.
- `AGENT_SESSION_RELAY_INGRESS_TOKEN`: this machine's dedicated inbound relay token.

Machine identity uses the existing `--machine`/`AGENT_SESSION_MACHINE` contract.
The existing operator bearer must be configured and distinct from both relay
credentials. Partial config or unsafe URL/token combinations fail startup.
The edge's `AGENT_CONSOLE_COORDINATION_RELAYS` maps each machine to its outbound
and ingress credentials. Provider launches remove these secrets (including the
edge aggregate) from inherited process and tmux environments.

Agents use their normal session capability and the same state root as their
daemon. `message peers --session "$AGENT_SESSION_ID" --format json` discovers
eligible destinations. Send with `--to-machine`, then poll `message delivery`;
`queued` is not a remote persistence receipt. Existing inbox/show/ack commands
operate locally, and reply automatically routes to the original source machine.

Installed-artifact isolated acceptance (Node builtins only):

```sh
node crates/agent-session/tests/fixtures/remote-mailbox-acceptance.mjs \
  --agent-session-bin /absolute/immutable/release/agent-session
```

Add `--previous-agent-session-bin` for an old-writer roundtrip: message mutation
preserves remote origin and receipt TTL, broker authentication stays available,
and an old reply cannot target a local session. The fixture creates private temporary roots, real HTTP
daemons, an authenticated relay fixture, synthetic capabilities and exact child
cleanup. It prints a content-free JSON result. It does not exercise real Console
ownership; edge tests and fleet acceptance cover that boundary.

Disabling all three federation values preserves local messaging and remote state.
Rollback may restore an older daemon for local operations: registry schemas and
existing sessions stay unchanged. Retain `coordination/federation-journal.json`;
pending remote deliveries pause until a federation-capable daemon resumes.

## Emergency shell prerequisites

Install `zsh` and `tmux` on hosts that expose emergency shells. Shell routes
require the machine bearer, including status reads. The edge owns principal and
machine authorization. Each principal keeps one fixed tmux session under the
existing host account; sharing that account means sharing host permissions.
Leaving a client detaches; an explicit fenced DELETE or `exit` stops the shell.
See [the Shell contract](../specs/serve-api-v1.md#emergency-shells) for the wire
protocol and fixed-name collision behavior. Daemon restarts preserve tmux but
host/tmux restarts require a new explicit Open.

## Admit a local mailbox service

Choose the least privilege each active service generation needs.

- Use `"scope": "board-read-only"` for unattended board readers such as
  periodic snapshot exporters. They can query the federated board only.
- Use `"scope": "mailbox"` for services that also send bounded private
  messages to managed sessions and poll their [own inbox](../specs/coordination-mailbox-v1.md#service-recipients).
  Omitting `scope` grants `mailbox`. A null or unknown scope invalidates the document.

Neither scope grants session creation, prompt, shell, session mailbox access
or session capability.
Use a dedicated credential, never an operator bearer, federation token, or a
borrowed session capability. `serve --mailbox-services-file FILE` (fallback:
`AGENT_SESSION_MAILBOX_SERVICES_FILE`) references the admission document.
Omission disables mailbox service admission. This setting is separate from
`serve --config` and from the submitting job's CLI arguments.

Both scopes use the same board command:

```bash
agent-session --state-dir "$DAEMON_STATE_DIR" board \
  --service reporter --service-generation generation-2 \
  --credential-file "$SERVICE_CREDENTIAL_FILE" --format json
```

Enable the daemon board and federation, and configure a compatible aggregator
service-board grant for the service, exact generation, permitted source
machines, and explicit target owners and machines. For a board reader, grant
only the service-board route at the relay. Remove any separate service
discovery and message delivery grants. Local admission cannot change relay
permissions. A board grant mismatch returns `board-service-denied`.

Machines configured inactive are omitted from the view, as are machines outside
the grant; callers cannot distinguish those cases from the view alone. Granted
active machines that are unreachable or stale remain listed as unavailable.
Lineage references outside the grant are null. Local credential or generation
refusal returns non-retryable `board-service-unauthorized` with
`next_action: request_service_admission`.

The result is read-only; `data.mode` is `federated`, and each permitted machine's
`available` and `last_seen_at` fields expose freshness. A failed peer remains
in the machine list. Authentication and relay failures are explicit; a service
query never silently returns a local board. The service board does not expose
mailbox bodies or grant session authority.

Operator activation is a separate deployment decision:

1. Choose the daemon state root and private absolute admission/credential paths
   in deployment configuration. Run the daemon and the service job as the same
   trusted OS user. These owner-only files authenticate credential possession;
   they do not isolate mutually untrusted processes running as that user.
2. Provision a fresh unpredictable 32–256 byte printable ASCII service token
   through the deployment's credential mechanism. Place it in a private regular
   file owned by that user, mode `0600`, with one link and at most 257 bytes.
   Surrounding whitespace within that file bound is stripped. Protect its parent directories. Do not use argv,
   an exported token, inline serve configuration, logs, or a session credential.
3. Write the following reference-only document as a private regular file owned
   by that user, mode `0600`, with one link and at most 32 KiB. Replace the example path with the
   credential's absolute path. The service ID and generation are non-secret
   selectors of 1–128 ASCII letters, digits, hyphens, underscores, or dots.
   At most 32 services are active, with one active generation per ID. The
   local reply contract uses the following document, including `retired`
   even when the array is empty.

   When upgrading an existing admission document, stage a private copy with
   the current `schema_version`, the same active `services` entries, and an
   empty `retired` array. Activate the converted document with the daemon
   that supports local service replies in the same deployment. Preserve any
   retirement markers in later rewrites.

   ```json
   {
     "schema_version": "agent-session.mailbox-services.v2",
     "services": [
       {
         "service_id": "reporter",
         "service_generation": "generation-2",
         "credential_file": "/absolute/private/reporter.credential",
         "scope": "board-read-only"
       }
     ],
     "retired": [
       {
         "service_id": "reporter",
         "service_generation": "generation-1"
       }
     ]
   }
   ```

4. Supply the admission path when the operator next starts the owning daemon:
   add `--mailbox-services-file "$SERVICE_ADMISSION_FILE"` to its existing
   invocation. Continue supplying its independent operator bearer through
   `--token-stdin`. This feature does not restart or configure a running daemon.
5. Run the board command above and verify `data.mode` is `federated`.
   For a job that also needs mail, set its scope to `mailbox` and configure
   the current full recipient session ID before sending.

   ```bash
   agent-session --state-dir "$DAEMON_STATE_DIR" message service-send \
     --service reporter --service-generation generation-2 \
     --credential-file "$SERVICE_CREDENTIAL_FILE" \
     --to "$RECIPIENT_SESSION_ID" \
     --body-file "$REPORT_BODY_FILE" \
     --idempotency-key "$REPORT_OPERATION_KEY" --expires-in 24h --format json
   ```

No `AGENT_SESSION_ID`, session incarnation capability, or inference is required.
The body file must be a regular, non-symlink UTF-8 file, 1–16384 bytes, without
forbidden controls. Expiry defaults to 24 hours and may be at most seven days.
The request uses the existing private daemon endpoint file, HTTP on loopback,
and a service bearer header; redirects are refused. The daemon accepts only a
direct loopback transport peer, rejects forwarding headers, caps concurrent
service work at 16 and decoded body buffering at a bounded size, and times out
body reads after two seconds. Admission and credential references are read and
validated at authorization and again before persistence, including retries.
Unknown, removed, stale-generation, unsafe-file, and incorrect-token callers
are denied with `mailbox-service-unauthorized` and no path, token, or body.

To downgrade a running generation, preserve the ID, generation, credential
reference and retirement markers. Set its active entry's `scope` to
`board-read-only` in a private file and atomically replace the admission file.
The daemon rechecks it without a restart. Update relay grants separately.
Verify the board query succeeds and `message service-inbox` fails with
`mailbox-service-scope-denied` (HTTP 403, CLI exit 65). This non-retryable
error also covers local and remote sends, show, ack and service retries.

Sessions receive `mailbox-service-recipient-scope-denied` for new replies
to earlier messages. The daemon stores nothing for those attempts. Identical
replays of committed session replies return the original receipt. Existing
mail and committed outbox entries follow their usual lifecycle. Restoring
`mailbox` for the same generation allows new replies again.

Revoke admission by atomically replacing the document without the active
entry or removing its credential file. For explicit retirement, remove the
active entry and append its exact service ID and generation to `retired` in
the same rewrite. Preserve the credential-free marker in subsequent rewrites
even when the same ID has a fresh active generation. For rollover,
provision a fresh distinct credential and a generation that has never been
used for that ID, then update the service job. The new generation has an
empty inbox and a separate idempotency namespace. Old mail expires under
its original address.

Use the guarded operator configuration process that owns these private files.
The daemon re-reads them without restart. Submissions concurrent with
revocation linearize at their final authorization check. Revocation blocks
subsequent service operations and service submission replays without deleting
messages or cancelling committed outbox entries.

Retry the identical submission with the same key after an uncertain response.
A retained key binds request content, destination and service generation;
changing the body or routing selectors conflicts. A successful local response
proves mailbox persistence and notification scheduling, not reading or work
acceptance. A remote response initially proves source outbox persistence.
Repeating the same submission returns its current delivery state without
rediscovering or redirecting the queued destination. Rejected or uncertain service envelopes remain in the private journal until
message expiry, counting against its existing outbox budgets; the existing
daemon drain wakes at expiry to compact their bodies. Local source receipts use
the existing 24-hour receipt lifetime; remote identity retention extends through
expiry plus 24 hours. Queue/quota exhaustion rejects rather than evicting live
messages. Service bodies are returned only by the existing authenticated
session recipient show/wait operations as `service_message`. Content cannot
authorize additional work.

Under the local reply contract, services poll with `message service-inbox`,
read a reply with `message service-show`, and free capacity with
`message service-ack`. Use the same `--service`, `--service-generation` and
`--credential-file` selectors for each operation.

### Remote service activation prerequisite

Add `--to-machine "$RECIPIENT_MACHINE"` for a remote recipient. The existing
federation must be configured and the relay must explicitly support the
[service wire contract](../specs/session-coordination-v1.md#service-origin-submission).
The relay must authenticate the source machine's existing transport credential,
validate the separately admitted service ID/generation against that machine,
and authorize the destination ownership tuple. Merely echoing request source
strings is insufficient. Service admission at a local daemon does not admit a
service at the relay. Deploy compatible source/destination daemons and relay
support before enabling remote jobs; existing session envelopes retain their
original schema. Incompatible or unavailable relays fail safely, retaining the
existing outbox/delivery evidence. Recipient movement or replacement never
retargets a committed envelope; resolve a new recipient and use a new operation
only after the operator has reconciled the old delivery state.

Service route setup errors name the boundary that needs configuration:

| Code | Operator action |
| --- | --- |
| `mailbox-service-route-missing` | Set all three `AGENT_SESSION_RELAY_URL`, `AGENT_SESSION_RELAY_TOKEN` and `AGENT_SESSION_RELAY_INGRESS_TOKEN` in the owning daemon's environment, using the deployment's dedicated transport credentials, then restart that daemon. Setting them only on the submitting job does not configure the daemon. |
| `mailbox-service-relay-unsupported` | The hub returned HTTP 400 for service discovery. Point `AGENT_SESSION_RELAY_URL` at a relay implementing `GET /api/coordination/peers/v1` with `source_service_id` / `source_service_generation` and `POST /api/coordination/relay/v1` with service-origin envelopes; deploy that support and register the source machine/service ID/generation at that relay. A relay supporting managed-session messaging alone is insufficient. |
| `mailbox-service-relay-forbidden` | The hub returned HTTP 403 for service discovery. Verify the source machine/service ID/generation registration and authorized recipients at the configured relay. This refusal does not establish which admission rule denied the request. |

These errors use exit 69, `retryable=false` and operator recovery. Their fixed
messages contain setting and protocol names, never configuration values or hub
diagnostics. The daemon HTTP response and CLI retain the same typed error.
Local mailbox-services admission on either host grants no hub service authority;
there is no daemon-local setting that upgrades a hub lacking this protocol.
Loopback-only listening is supported: federation uses outbound HTTP from the
source daemon. Managed-session remote messaging and local service submission
keep their existing behavior. Connection failures and hub unavailability retain
the existing retry behavior; changing configuration never retargets a committed
submission.

## Admit a Console-start service

Console-start admission is a separate, opt-in authority from mailbox service submission. It lets a
deterministic service start a Console-owned root session for an admitted owner on an admitted machine,
and grants no mailbox, shell or session capability. Use a dedicated credential that differs from the
operator bearer, the relay tokens and every mailbox service credential.

1. Provision the credential and the admission document as for a mailbox service: private regular
   files owned by the daemon's user, mode `0600`, one link, absolute credential path.
2. Write the document described in
   [Service Console starts v1](../specs/session-coordination-v1.md#service-console-starts-v1), listing
   exactly the owners, target machines and maximum request lifetime the service may use.
3. Supply it when the daemon starts: `--console-start-services-file "$CONSOLE_START_ADMISSION_FILE"`
   (or `AGENT_SESSION_CONSOLE_START_SERVICES_FILE`). The daemon must have federation configured.
4. The service job runs `agent-session start --via-console --service ... --reconcile` after any
   uncertain response, and repeats the identical request, including `--expires-at`, to replay a result.

Revoke by replacing the document without the entry or removing its credential; both take effect on the
next request without a restart. Rotate by provisioning a new credential and generation; operation
receipts stay reachable across the rotation. The aggregator must accept the service-selector create and
board shapes in the specification; until it does, an aggregator that rejects them answers with its own
typed code (the operation is `not_created` and retryable) and an unreadable answer is
`console-start-unavailable` (the operation is `ambiguous`).
