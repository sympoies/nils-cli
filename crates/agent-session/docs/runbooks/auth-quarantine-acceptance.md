# Authentication quarantine fixture acceptance

Use this headless recipe for [#3005](https://github.com/sympoies/nils-cli/issues/3005)
for offline recovery tests. For the installed two-account check, see the
[guest fixture](#installed-two-account-fixture). The offline suite exercises the existing
recovery implementations with disposable state, synthetic credentials and fake
provider/control responses. It requires no account login, running session,
daemon, desktop or provider connection.

## Check Claude refusal without credential publication

From the repository root on Linux, run the two debug unit tests together.

```bash
source scripts/dev-env.sh
CARGO_BUILD_JOBS=4 python3 scripts/ci/gate-resources.py -- \
  cargo nextest run --locked -p nils-agent-session --lib \
  --no-tests fail --test-threads 1 claude_auth_failure::
```

The default daemon router must return HTTP 404 for the injection request.
Only the second test adds a route to its isolated in-process daemon router.
It uses temporary state, fake tmux and a synthetic broker with no publication
capability. No socket, provider login or runtime module is needed.

The fixture submits Claude's structured `StopFailure` with
`authentication_failed` and runs one daemon observation tick. For this
parentless session, `diagnose` must include `auth-owner-unavailable` with the
incident's correlation digest. The test then runs the command logic for
`account switch <id> --account alpha --expected-incarnation <current>`.
Expect `claude-account-recheck-refused`, `runtime_adoption_required`,
`last_published_at: null` and `restart_performed: false`. The same incarnation
must remain quarantined.

## Run the fixtures

From the repository root on Linux, use the repository Rust toolchain,
`cargo-nextest`, Python 3 and a working systemd user manager with cgroup v2.
The Claude fake-runtime fixture also requires `setsid` on `PATH`.
See the [workspace maintenance reference](../../../../docs/runbooks/workspace-maintenance-reference.md#gate-resource-budgets)
for resource admission prerequisites. The gate queues behind other checks,
applies its memory budget and clamps build concurrency to its runner limit.

```bash
source scripts/dev-env.sh
CARGO_BUILD_JOBS=4 python3 scripts/ci/gate-resources.py -- \
  cargo build --locked -p nils-agent-session --bin agent-session
CARGO_BUILD_JOBS=4 python3 scripts/ci/gate-resources.py -- \
  cargo nextest run --locked -p nils-agent-session --lib \
  --no-tests fail --test-threads 1 \
  -E 'test(/^restart::tests::auth_recovery_tests::recheck::/) | test(/^serve::account_drain::tests::queued_same_account_recheck_/)'
```

Build and test with the same `CARGO_TARGET_DIR` (leave it unset for the Cargo
default). The unit-test launcher requires the matching `debug/agent-session`
binary for its disposable coordination broker, even with an installed CLI on
`PATH`.

Expect the selected Claude recheck/schedule cases and four Codex queued-repair
cases to pass; record the current selected count. An empty selection fails. Any failure leaves this
acceptance incomplete; retain the failing test name and typed result rather
than retrying against a real account.

The tests allocate temporary session state and provider configuration. The
Claude broker returns a temporary config directory containing a synthetic
`.credentials.json` and publication metadata; the fake runtime records input
locally. The Codex broker returns fixed fixture-only access credentials, and an
in-process control channel simulates successful or refused binding. They do
not inspect the operator's credential files or contact either provider. Test
teardown owns the temporary files and fake pane processes; no manual credential
setup or cleanup is needed.

## Interpret the result

| Case | Expected evidence |
| --- | --- |
| Claude republished | `auth_recheck_unchanged_valid_publication_requires_independent_provider_proof` refuses a recheck with `provider_verification_required` and keeps the failed resident quarantined after a valid publication. |
| Claude guarded restart | `auth_recheck_guidance_preserves_drafts_and_restarts_the_same_account` refuses to restart over a draft, then restarts the same account and submits fresh synthetic input. A later authentication failure quarantines the new runtime again. |
| Claude unrepaired | `auth_recheck_refuses_while_credentials_are_unrepaired` covers unchanged publication and missing synthetic credentials; receipts stay unchanged and admission returns `auth-quarantined`. |
| Claude automatic recovery | `daemon_recheck_keeps_failed_resident_quarantined_after_publication` exercises the daemon tick; the remaining schedule cases cover exhaustion, carried quarantine, publication fences, account mismatch and preserving queued intent. |
| Codex repaired | `queued_same_account_recheck_settles_after_confirmed_bind` starts with `apply_failed` and `blocked_no_credential`, queues the same account, runs daemon repair without a prompt, and admits input only after a confirmed bind settles quarantine. |
| Codex unrepaired | `queued_same_account_recheck_refusal_keeps_quarantine` retains failed binding and quarantine after broker refusal. |
| Codex concurrent/storage failure | The other two queued-repair cases preserve a newer authentication failure and prove retry after incident-store failure. |

On current main, [#3475](https://github.com/sympoies/nils-cli/pull/3475)
supplies Codex settlement after confirmed queued repair, and
[#3515](https://github.com/sympoies/nils-cli/pull/3515) supplies bounded Claude
automatic rechecks. A credential pull alone is not proof of a successful Codex
bind. The operator's explicit queued repair owns account mutation; the Claude
automatic recheck only checks credentials and never changes account selection
or queued intent.

## Tester handoff

Report the checkout commit, the command above, the selected/passed/failed test
counts and whether the fixtures ran without live credential operations. These
results establish synthetic recovery and admission behavior. They do not prove
native provider authentication or delivery of a real model turn: Codex binding
is simulated, and Claude `send` reaches a fake terminal.

Keep any live post-release verification separate and assigned to the scheduled
tester with an approved disposable account. The tester must verify actual
native binding and subsequent input after credential repair. This recipe does
not require creating a real quarantine or manipulating real credentials.
Person/watchdog notification transport is also separate; see the
[authentication alert delivery contract](../specs/auth-alert-delivery-v1.md).

## Publication and recovery acceptance (#2954)

The `publication_acceptance` module adds an offline publisher-to-recovery
harness for [#2954](https://github.com/sympoies/nils-cli/issues/2954). Its Python
broker is under `tests/fixtures/auth-publication/` in this crate. It accepts only
two synthetic accounts and a caller-supplied disposable root. It stages
synthetic credential/configuration files, then reads back their contents and
permissions before emitting completed publication/store receipts. It never
reads a real account, contacts a provider or edits incident/registry authority.
Its fixed timestamps and identities are fixture data, not live evidence.

Run from the repository root with Rust **1.100.0**, `cargo-nextest`, Python 3,
`setsid` and a systemd user manager. Use one build directory for all commands:

```bash
source scripts/dev-env.sh
export CARGO_BUILD_JOBS=4
python3 scripts/ci/gate-resources.py -- \
  cargo +1.100.0 build --locked -p nils-agent-session -p nils-agent-hook --bins
python3 scripts/ci/gate-resources.py -- \
  cargo +1.100.0 nextest run --locked -p nils-agent-session --lib \
  auth_recovery_tests --no-capture
python3 scripts/ci/gate-resources.py -- \
  cargo +1.100.0 nextest run --locked --workspace --lib \
  synthetic_publication_ --no-capture
bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast
```

The workspace-selected run must select both new tests, including their JSON
comparisons. The first focused run also covers existing authentication guards,
draft/readiness protection and unknown-effect non-replay. Its shared-account
fixture uses the built `agent-hook` dispatcher and `agent-session activity event`
to verify one late recovery per revoked sibling, the publication deadline,
wrong-account rejection, and the subagent exclusion. The local-fast gate
owns its resource admission and memory budget. Run each command separately.
If sccache reports a socket path that is too long, repeat only the failed
command with `TMPDIR=/tmp`. Temporary stores and fake pane process groups are
owned by the fixture teardown, including on assertion failure.

The offline harness alone leaves every installed-provider row **UNRUN**.
See the [guest run](#installed-two-account-fixture) for independent results.

| Acceptance row | Synthetic evidence |
| --- | --- |
| Incident and quarantine | Normal main-thread structured hook ingress, typed `auth-quarantined`, no paste/submission |
| Publication prerequisite | Advertised `credential_state_v1`; runtime-bound launch checkpoint; matching identity/epoch; newer generation and different snapshot; incomplete stores cannot restart; completed verified stores can |
| Recovery and identity | Existing stop/resume/readiness controller; stable managed session/conversation, advanced runtime incarnation/generation; fresh guarded submission |
| Initial refusal prevention | Publication completed before launch; synthetic launch store and checkpoint both use generation 2; fresh input admitted without an incident |
| Wake outcomes/history | Existing `inspection_retains_wake_deferral_after_a_later_generation_is_submitted` checks eight bounded reason/timestamp entries after a newer submitted notification; submission is not consumption |
| Draft, auth and unknown effects | Existing recovery guards plus the harness's retained unknown operations, no replay and one fresh guarded send |
| Registry writer fence/readers | Existing `notification_history_registry_fences_older_writers_and_preserves_its_version` preserves the v5 history fence and matching reader admission; later registry features may require a stronger fence |
| Cleanup | Temporary-root and fake-pane ownership; existing restart fixture teardown tests |

The initial-prevention case models a publication-before-launch barrier. It does
not establish resident credential reread acknowledgement, provider overlap,
a successful provider request, or zero refusals during refresh. These remain
separate proofs under the [recovery contract](../specs/claude-auth-recovery-v1.md#ordinary-replacement-and-evidence-limits).
No new product behavior is implied by a passing harness.

### Installed Claude compatibility probe

The [explicit endpoint probe](https://github.com/sympoies/nils-cli/issues/2954#issuecomment-8106722146) and
[default endpoint probe](https://github.com/sympoies/nils-cli/issues/2954#issuecomment-8106881503) used Claude Code **2.1.354** with
`agent-session` and `agent-hook` **1.47.17** on Linux. The default endpoint probe
bound a synthetic account and completed the first turn. The idle switch stopped
at runtime teardown. See the [subsequent guest check](#installed-two-account-fixture) for the working mount layout.

#### Repeat the two probes

Use a separate disposable root for each probe. Allow up to ten minutes per
run, including cleanup. The live acceptance rows require the separate fixture
described below.

1. Start with an empty environment and a new private home, working directory,
   runtime and session state. Mount only the system tools, installed binaries
   and fixture sources read-only. Give the whole process tree private PID,
   mount and network namespaces. Use the repository resource gate with
   `NILS_CLI_GATE_MEMORY_MAX_GIB=6` and verify zero swap. Require only `lo`,
   no external routes, a successful local connection and unreachable IPv4 and
   IPv6 test destinations before starting Claude. Omit host homes, resolver
   configuration, runtime sockets, login state and inherited provider variables.
2. Choose the HTTP or HTTPS settings below. Bind the
   [fixed streaming responder](../../tests/fixtures/native_notice_inference.py)
   to IPv4 loopback. Match the synthetic bearer for each request to
   `/v1/messages` and count matches by account. Drop request content. For the
   failure turn, return HTTP 401 with a JSON `authentication_error` for the
   selected account. Allow four minutes for interactive retries.
3. Use the [synthetic broker](../../tests/fixtures/auth-publication/broker.py)
   with a fresh private root. Run `stage` then `publish` at generation 1 for each
   of `alpha` and `beta`. Configure `AGENT_SESSION_CLAUDE_ACCOUNT_BROKER` with
   the broker argv including `--root`. Prepare each synthetic config directory
   with onboarding and trust for the disposable working directory only. Use
   a shared disposable `projects` directory for the resume check. Install the
   [activity policy](../../tests/fixtures/native_notice_runtime.py) with
   `StopFailure` added to the Claude events. Run
   `agent-session activity setup --agent claude --apply` for each temporary
   `CLAUDE_CONFIG_DIR`. Check that the installed settings include the hook.
4. Clear `CLAUDE_CONFIG_DIR` before starting `agent-session serve`. Unset
   `TMUX` and point `AGENT_SESSION_TMUX_BIN` at a wrapper that always supplies
   `tmux -S` with an absolute socket in a new private directory. Use a private
   loopback control port and supply a fresh synthetic operator token via
   `--token-stdin`. Create a Claude session through `POST /sessions` with
   a JSON body like the following. Substitute the disposable working directory
   for `<work>` and read back `GET /sessions` after the turn.

   ```json
   {
     "id": "auth-probe",
     "agent": "claude",
     "claude_account": "alpha",
     "cwd": "<work>",
     "prompt": "Synthetic fixture seed.",
     "agent_args": ["--model", "sonnet"]
   }
   ```

5. For an idle switch, wait for `turn_state.phase=waiting` and a completed
   source response.
   Send `PUT /sessions/{id}/account` with `account=beta` and the observed
   `session_incarnation` as `expected_session_incarnation`. Require a new
   incarnation bound to the target, the same managed session and provider
   conversation, no queued intent and a fresh answer using the target account.
6. Terminate the owned daemon and close only the private tmux server by its
   exact socket. Tear down the PID namespace and temporary mounts even on
   timeout. Verify that the owned processes, listener, socket, synthetic
   stores, certificate material and scratch files are gone before retrying.

#### Observations

**Explicit endpoint.** Set `ANTHROPIC_BASE_URL` to the private HTTP responder
and `ANTHROPIC_AUTH_TOKEN` to a fixture-only value. A direct Claude print turn
returned the exact fixed answer with exit 0. The installed daemon selected
the source and read its credential state, but projected `state=unsupported`,
`supported=false` and `applicable=false`. The [current account contract](../specs/serve-accounts-v1.md#claude-account-broker)
rejects an explicit account with a custom endpoint at create time with
`400 local-claude-account-conflict`.

To repeat the authentication failure, reject the first interactive turn and
all retries. Inspect `GET /sessions` for the incident. The installed hooks
reported `auth_incident.status=auth_failed` with `source=claude_stop_failure`
after 23 matching requests over about 186 seconds. A 35-second check expired
during retries. The guest recipe allows for the observed retry window and checks guarded
refusal separately on a bound account.

**Default endpoint.** Omit endpoint and direct authentication overrides from
the launch. In the sandbox alone, resolve only `api.anthropic.com` to loopback
using the guest's private hosts file.
Serve HTTPS on port 443 with a matching certificate from a throwaway CA and
supply the CA only to Claude using
[`NODE_EXTRA_CA_CERTS`](https://code.claude.com/docs/en/network-config#custom-ca-certificates).
Set `env.ANTHROPIC_AUTH_TOKEN` in each materialized account's `settings.json`
to a distinct synthetic marker.
The session reported `state=bound`, `supported=true`, `applicable=true` and
three source-account requests. The broker materialized the target and served
its credential state. Two idle attempts returned HTTP 500
`session-termination-failed` with reason `runtime-identity-unavailable`.

The missing per-pane scope is the likely cause. The sandbox had no user
manager, and the daemon and tmux pane shared the resource scope. In the tested
release, [Linux process capture](https://github.com/sympoies/nils-cli/blob/v1.47.17/crates/agent-session/src/lib.rs#L7693)
returns no control group when the pane shares the observer's cgroup.
[Runtime teardown](https://github.com/sympoies/nils-cli/blob/v1.47.17/crates/agent-session/src/runtime_teardown/split_scope.rs#L343)
requires a distinct control group and returns that reason when it is missing.
The same reason can also indicate missing process-session identity. The later guest check changed both the scope and the mount layout, so
it cannot isolate the original cause.

**UNRUN in the initial probes** — idle switch completion and a fresh target answer, busy-turn
switching, bound-account quarantine and release after publication, draft
preservation, and the tester's acceptance run. Probe cleanup found no surviving
workers, sockets, certificates, keys or temporary scripts.

### Installed two-account fixture

Run this opt-in check only inside a disposable, unprivileged offline Linux guest.
It exercises the installed Claude Code terminal. The API, both accounts and
all credentials are synthetic. Never mount a user home, provider store, agent
registry, host runtime socket or host cgroup tree into the guest. Never sign
in, copy credentials, change a registry or disable a lifecycle guard.

#### Prepare the guest

Use a clean source tree, a credential-free non-root guest user, a working
systemd user manager with a delegated cgroup v2 subtree and the following
tested versions.

| Component | Tested version or setting |
| --- | --- |
| Ubuntu x86-64 | 26.04, systemd 259, Python 3.14, Bubblewrap 0.11, OpenSSL 3.5 |
| tmux | 3.6 with per-pane systemd scopes |
| Claude Code | 2.1.354 |
| agent-session and agent-hook | 1.47.19 from the same release |
| Resources | Four vCPUs, 16 GiB guest memory, one run at a time. The repository gate requires 8 GiB available, caps the slice at 6 GiB and disables swap. |

Install the three release binaries in `/usr/local/bin`. Include Bash, coreutils,
Git, iproute2, util-linux, CA certificates, the user bus and the matching shared
libraries. Enable lingering for the disposable user. The guest must allow nested
unprivileged user namespaces. The tested guest required the AppArmor profile
`bwrap-userns-restrict` to be disabled **inside the disposable guest only**.
Leave the host policy unchanged. Remove all guest network adapters, including
inherited devices, before starting the check.

From a clean shell in the guest checkout, run the following preflight. Expect
only `lo` up, no default routes and one cgroup2 mount rooted at `/` at
`/sys/fs/cgroup`. Use only the guest hierarchy. The test user must have no
writable cgroup paths outside its own delegation.

```bash
source scripts/dev-env.sh
ip -br link
ip -4 route show default
ip -6 route show default
grep ' - cgroup2 ' /proc/self/mountinfo
systemctl --user is-system-running
sha256sum /usr/local/bin/{agent-session,agent-hook,claude}
```

The supervisor starts the repository gate with an empty environment plus an
allowlist. It creates a private network namespace, brings up loopback and
passes an already-bound HTTPS socket to Bubblewrap. The worker uses the
guest user's UID and PID view. It checks unreachable IPv4 and IPv6 test
destinations and connects to loopback using the normal API name before
launching Claude. A disposable CA is trusted only by the synthetic profiles.
The private tmux server keeps an anchor session alive while the managed pane
is replaced. A second bind under the cgroup mount invalidates the saved mount
identity and can leave a vanished scope unverifiable.

#### Run one row

Start from the guest checkout. Use a fresh setup for each row. The supervisor
runs in the foreground. The commands below pass one row on standard input.
For interactive use, run the setup line without the pipe and enter `probe`,
one `exercise` command and `cleanup` on separate lines.

```bash
source scripts/dev-env.sh
fixture=crates/agent-session/tests/fixtures/claude-auth-acceptance.py
printf 'probe\nexercise idle\ncleanup\n' | env -i PATH=/usr/bin:/bin python3 -IB "$fixture" setup
printf 'probe\nexercise busy\ncleanup\n' | env -i PATH=/usr/bin:/bin python3 -IB "$fixture" setup
printf 'probe\nexercise draft\ncleanup\n' | env -i PATH=/usr/bin:/bin python3 -IB "$fixture" setup
printf 'probe\nexercise release\ncleanup\n' | env -i PATH=/usr/bin:/bin python3 -IB "$fixture" setup
```

Budget ten minutes per run, including teardown. Allow up to 245 seconds
for Claude's authentication retries and up to 135 seconds for the automatic
controller to finish its attempt. A row passes only with exit zero,
`PASS setup`, `PASS launch-checkpoint`, its own `PASS exercise` result and
`PASS verify-clean`. Record `UNRUN` and the reported reason for missing
prerequisites. A failed assertion or timeout is a failure. Stop at the
first failure and retain only the typed result, versions and timing.

| Row | Required observations |
| --- | --- |
| `idle` | Both publications complete before launch. The guarded account PUT immediately replaces a waiting source. |
| `busy` | A real request waits at the listener. The target queues with `turn_busy`, the source remains bound and finishes the held turn before replacement. |
| `release` | The installed main-thread StopFailure hook establishes a current `auth_failed` incident. Admission stays closed through pending publication. The same-account PUT reports `restarted` after verified generation 2. |
| `draft` | A guarded text-only send places a draft before quarantine. The same-account PUT defers with `composer_not_empty`. The exact draft, runtime and quarantine survive. Use a separate empty-composer run for release. |

Both quarantine rows require `409 auth-quarantined` with a keyed refused
receipt and a separate direct guarded refusal with `pasted=false` and
`submitted=false`. Both use `/prompt/v2`. The keyed envelope projects
only the receipt. The broker stages the new account marker before completing
the publication and verifies the on-disk stores under a lock.

Every successful replacement must advance runtime generation by one, change
incarnation, preserve managed session and provider conversation, clear the
queued intent, reject a stale incarnation and complete a fresh authenticated
turn carrying the earlier exchange. The fixture checks the recorded assistant
answer for each required turn in the same temporary conversation. The private
listener answers only the two synthetic identities. It retains counters and drops request content.

An optional trusted, self-contained guest observer can be passed to setup
with `--consumer /absolute/path/to/observer`. It runs inside the sandbox
after quarantine, before publication, with a 15-second bound. It receives a
JSON object with `url`, `token`, `session` and `incarnation` on stdin.
Inspect the session read-only, retain no input, and exit zero for success.

#### Installed results

With the pinned versions, `idle` and `busy` passed in 22 and 41 seconds
including setup and cleanup. Allow about four minutes each for `draft` and
`release`. Quarantine, guarded refusals, verified publication, draft
preservation and cleanup passed. A second setup was refused while the
first was active. Interrupting the first also passed cleanup.

**FAIL** — [#5505](https://github.com/sympoies/nils-cli/issues/5505) blocks
operator release. With no draft entered, the installed client displayed a
native failure hint. The guarded PUT returned HTTP 422
`claude-account-recheck-refused`, `restart_deferred`, `composer_not_empty`.
The fixture exits nonzero. On this row the replacement, conversation
continuity, renewed admission and fresh answer remain **UNRUN** because
there was no restart. Do not clear the hint or bypass the guard.

#### Cleanup and evidence

`cleanup` or EOF ends the foreground run. The repository gate reaps the
private slice even on interrupted or partial runs. The supervisor checks
the private network namespace and socket, removes the temporary tree with
the CA, broker, registry and histories, and checks its absence. Require
`PASS verify-clean`. On a cleanup failure discard the disposable guest
before another attempt. Do not target a default tmux server.

Automatic provider verification is **UNRUN** on this image. It lacks the
independent network-backed `claude-cli diag rate-limits` prerequisite.
No synthetic helper response is used. Operator Re-verify, automatic
verification, notification consumption and the tester's separate
[#3032](https://github.com/sympoies/nils-cli/issues/3032) row are distinct.
The following installed checks remain **UNRUN**.

- Notification deferrals, later history, consumption and writer compatibility
  need separate mailbox and reader controls. Never start an old writer.
- Initial refusal prevention needs a resident adoption or overlap barrier.
  A completed publication and a successful restart cannot establish it.
- Unknown-effect replay needs an independent interrupted operation. The
  offline regression suite covers this case with a fake runtime.
- The scheduled tester owns the consumer integration and #3032. A guarded
  refusal preserving a draft does not prove a restart through a draft.

For offline contract checks, run from the checkout without starting Claude.

```bash
source scripts/dev-env.sh
CARGO_BUILD_JOBS=4 python3 scripts/ci/gate-resources.py -- \
  python3 -IB crates/agent-session/tests/fixtures/test_claude_auth_acceptance.py
```
