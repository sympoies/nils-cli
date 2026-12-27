# Authentication quarantine fixture acceptance

Use this headless recipe for [#3005](https://github.com/sympoies/nils-cli/issues/3005)
when live credentials cannot be revoked or altered. It exercises the existing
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
the synthetic account `alpha` and a caller-supplied disposable root. It stages
synthetic credential/configuration files, then reads back their contents and
permissions before emitting completed publication/store receipts. It never
reads a real account, contacts a provider or edits incident/registry authority.
Its fixed timestamps and identities are fixture data, not live evidence.

Run from the repository root with Rust **1.100.0**, `cargo-nextest`, Python 3,
`setsid` and a systemd user manager. Use one build directory for all commands:

```bash
source scripts/dev-env.sh
export CARGO_BUILD_JOBS=4
systemd-run --user --scope -p MemoryMax=6G -p MemorySwapMax=0 \
  cargo +1.100.0 build --locked -p nils-agent-session -p nils-agent-hook --bins
systemd-run --user --scope -p MemoryMax=6G -p MemorySwapMax=0 \
  cargo +1.100.0 nextest run --locked -p nils-agent-session --lib \
  auth_recovery_tests --no-capture
systemd-run --user --scope -p MemoryMax=6G -p MemorySwapMax=0 \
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
owns its resource admission and memory budget; do not nest it in the 6 GiB
scope. If sccache reports a socket path that is too long, repeat only the failed
command with `TMPDIR=/tmp`. Temporary stores and fake pane process groups are
owned by the fixture teardown, including on assertion failure.

| Acceptance row | Synthetic evidence | Live status |
| --- | --- | --- |
| Incident and quarantine | Normal main-thread structured hook ingress, typed `auth-quarantined`, no paste/submission | UNRUN |
| Publication prerequisite | Advertised `credential_state_v1`; runtime-bound launch checkpoint; matching identity/epoch; newer generation and different snapshot; incomplete stores cannot restart; completed verified stores can | UNRUN |
| Recovery and identity | Existing stop/resume/readiness controller; stable managed session/conversation, advanced runtime incarnation/generation; fresh guarded submission | UNRUN |
| Initial refusal prevention | Publication completed before launch; synthetic launch store and checkpoint both use generation 2; fresh input admitted without an incident | UNRUN |
| Wake outcomes/history | Existing `inspection_retains_wake_deferral_after_a_later_generation_is_submitted` checks eight bounded reason/timestamp entries after a newer submitted notification; submission is not consumption | UNRUN |
| Draft, auth and unknown effects | Existing recovery guards plus the harness's retained unknown operations, no replay and one fresh guarded send | UNRUN |
| Registry writer fence/readers | Existing `notification_history_registry_fences_older_writers_and_preserves_its_version` preserves the v5 history fence and matching reader admission; later registry features may require a stronger fence | UNRUN |
| Cleanup | Temporary-root and fake-pane ownership; existing restart fixture teardown tests | UNRUN |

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
at runtime teardown. The tester's account-switch row remains open.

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
during retries. The recipe below allows 30 seconds to trigger a failure.
This version exceeded that budget.
The guarded prompt refusal on a supported account still needs a separate check.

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
The same reason can also indicate missing process-session identity. A rerun
with a separate scope is needed to confirm the diagnosis.

**UNRUN** — idle switch completion and a fresh target answer, busy-turn
switching, bound-account quarantine and release after publication, draft
preservation, and the tester's acceptance run. Probe cleanup found no surviving
workers, sockets, certificates, keys or temporary scripts.

#### Offline guest for the switch check

**Untested provisioning plan.** Start with a disposable unprivileged LXD
system container. Use a disposable VM if the container cannot give each pane
its own scope. Both need a guest-local user manager and a delegated cgroup-v2
hierarchy. Keep the host's manager, cgroup tree and home directories outside
the guest.

- Target Ubuntu 26.04 LTS on x86-64 with systemd 259, `systemd-sysv`,
  `libpam-systemd`, `dbus-user-session`, `iproute2`, Bash, coreutils, procps,
  Git, Python 3.14, OpenSSL 3.5, Bubblewrap 0.11 and util-linux 2.41.
  Use tmux **3.6** with systemd scope support. Check the actual pane paths
  even when the package version matches.
- Plan for 4 vCPUs, 16 GiB memory, zero swap and 20 GiB free disk. Run one
  probe at a time with prebuilt tools. Compile and run workspace CI outside
  the guest. For this smaller dedicated guest set
  `NILS_CLI_GATE_MIN_AVAILABLE_GIB=8` and `NILS_CLI_GATE_MEMORY_MAX_GIB=6`.
  Verify the gate receipt reports a 6 GiB cap and zero swap. Check that the
  guest can bind loopback port 443 in the isolated network namespace.
- Install Claude Code **2.1.354** and the matching `agent-session` and
  `agent-hook` binaries from the same release. The probe used **1.47.17**.
  Record the new release's actual versions and checksums before testing.
  Include the matching shared libraries, CA certificates, shell utilities,
  `systemd-run`, `systemctl`, SHA-256 tools and the release's CLI dependencies.
  Transfer a clean source snapshot, packages, binaries and checksums with
  `lxc file push` or a read-only virtual ISO. Verify them in the guest.
  Remove every network adapter, including inherited devices, before handoff.
  Generate all synthetic state and certificate material in the guest.
- Create a disposable unprivileged user and group named `fixture`, both
  numeric ID 1000 in a fresh image. Run `loginctl enable-linger fixture`
  during guest provisioning so the manager stays available between execs.
  Confirm the user bus, runtime directory and delegated cgroup-v2 subtree
  are available. Add the release bin directory to the clean guest PATH.

From the host, use [LXD exec](https://canonical.com/lxd/docs/latest/reference/manpages/lxc/exec/)
with the guest ID in `guest`. For a VM without an exec agent, use its local
console as the same user. The commands below are untested in either guest.

```bash
lxc exec "$guest" --user 1000 --group 1000 --cwd /tmp -- /usr/bin/env -i \
  USER=fixture LOGNAME=fixture PATH=/usr/bin:/bin TERM=xterm-256color \
  XDG_RUNTIME_DIR=/run/user/1000 DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus \
  /bin/bash --noprofile --norc -c '
    set -eu
    umask 077
    HOME=$(mktemp -d)
    export HOME
    cd "$HOME"
    exec /bin/bash --noprofile --norc -i
  '
```

Run these checks as the guest user before launching Claude. Require a working
user bus, exactly one interface (`lo`, up), no default routes and two distinct
leaf scopes. A server scope alone cannot establish pane isolation. Allow up
to five seconds per pane for tmux to move it into its own scope.

```bash
(
  set -euo pipefail
  test "$(id -un)" = fixture
  test -O "$HOME"
  test -S "$XDG_RUNTIME_DIR/systemd/private"
  test -S "$XDG_RUNTIME_DIR/bus"
  systemd-run --user --scope --quiet /usr/bin/true
  test "$(ip -o link show | awk '{print $2}')" = 'lo:'
  ip -o link show lo | grep -q '<[^>]*UP[,>]'
  routes4=$(ip -4 route show default)
  routes6=$(ip -6 route show default)
  test -z "$routes4$routes6"
  unset TMUX TMUX_PANE
  root=$(mktemp -d "$HOME/panes.XXXXXXXX")
  socket="$root/server.sock"
  cleanup() {
    local status=$?
    tmux -S "$socket" kill-server || status=$?
    rm -f "$socket"
    rmdir "$root"
    exit "$status"
  }
  trap cleanup EXIT
  tmux -S "$socket" -f /dev/null new-session -d -s check 'sleep 60'
  tmux -S "$socket" split-window -d -t check 'sleep 60'
  panes=$(tmux -S "$socket" list-panes -t check -F '#{pane_pid}')
  previous=
  count=0
  for pid in $panes; do
    deadline=$((SECONDS + 5))
    while :; do
      path=$(sed -n 's/^0:://p' "/proc/$pid/cgroup")
      [[ ${path##*/} =~ ^tmux-spawn-[[:xdigit:]-]{36}\.scope$ ]] && break
      (( SECONDS < deadline )) || exit 1
      sleep 0.1
    done
    [[ $path == /* && $path != "$previous" ]]
    group="/sys/fs/cgroup$path"
    test -r "$group/cgroup.freeze"
    test -w "$group/cgroup.freeze"
    test -w "$group/cgroup.kill"
    test -r "$group/cgroup.events"
    children=$(find "$group" -mindepth 1 -type d -print -quit)
    test -z "$children"
    previous=$path
    count=$((count + 1))
  done
  test "$count" = 2
)
```

Set `AGENT_SESSION_TMUX_SCOPE=1` for the managed launch. Check the real
pane and daemon memberships again before the switch. Retain the guest's
[runtime identity checks](session-lifecycle.md#recover-a-stopped-runtime-with-a-populated-cgroup).
Destroy the guest and writable disk after collecting content-free results.

### Live fixture owner prerequisites

The resident tester must receive all of the following before any live row runs:

- An exact supported provider binary version, profile and isolated setup command.
  Claude Code **2.1.317** is the recovery contract's audited adapter version,
  not a verified disposable fixture. The earlier placeholder/401 attempt on
  **2.1.296** did not emit the required structured event. Neither is a claim
  that a working live fixture exists.
- A fixture-owner executable, referred to below as `FIXTURE`, with a private
  manifest and bounded commands for setup, launch, failure, publication,
  observations and cleanup. The owner must map these operations to supported
  provider/runtime interfaces; they are a handoff interface, not shipped CLI
  commands. Missing operations leave the corresponding row UNRUN.
- Fixture-owned broker argv, disposable account nickname, host/authority/epoch
  identity domain and isolated provider config/state/tmux ownership. No real
  account, copied authentication file or production broker store is permitted.
- A supported way to produce a **main-thread structured** authentication failure
  through the installed provider's normal hook path. A loopback 401 alone is
  insufficient. The owner supplies the trigger command and compatible profile;
  the tester must not write an incident or registry record to simulate it.
- A supported publisher that advertises `credential_state_v1` and exposes
  `credential-state --provider claude --account <fixture-account> --format json`.
  It must complete the same-identity/epoch higher generation with a different
  snapshot, matching target/authority/last-published versions, policy and
  publication timestamps, no failure, and every required store verified.
- Content-free observation commands for admission, launch checkpoint, incident
  and recovery receipts, runtime/conversation identity, notification reasons
  and timestamps, submission versus consumption, and actual fresh provider
  request outcome. Raw credential, pane, conversation and provider payloads
  must not enter retained evidence.
- Tester-owned disposable attachment/composer controls, unique message/request
  keys, fixture-only unknown-effect probes and process/state cleanup. Initial
  refusal prevention additionally needs an actual supported overlap/request
  barrier or version-bound resident-adoption proof; publication alone cannot
  demonstrate it.

### Bounded live recipe for the resident tester

Run only after release and resource scheduling. `FIXTURE` must be an absolute
executable supplied and reviewed by the fixture owner. Its manifest binds the
exact released CLI/provider versions, broker argv, disposable root and cleanup
ownership. The commands below define the required owner handoff interface;
until that executable/manifest exists, this recipe is **UNRUN**, not runnable
with the repository's synthetic broker substituted for a live publisher.

```bash
# All paths are supplied by the fixture owner; evidence is content-free.
: "${FIXTURE:?fixture owner executable required}"
: "${FIXTURE_MANIFEST:?reviewed private manifest required}"
: "${EVIDENCE_DIR:?allocated private evidence directory required}"
"$FIXTURE" setup --manifest "$FIXTURE_MANIFEST" --timeout-seconds 30
"$FIXTURE" verify-publication --generation baseline --timeout-seconds 2
"$FIXTURE" launch --timeout-seconds 30
"$FIXTURE" observe --row launch-checkpoint --timeout-seconds 2
"$FIXTURE" fail-auth --timeout-seconds 30
"$FIXTURE" observe --row quarantine --timeout-seconds 15
"$FIXTURE" stage-publication --generation newer --timeout-seconds 15
"$FIXTURE" observe --row incomplete-publication-refused --timeout-seconds 15
"$FIXTURE" publish --generation newer --timeout-seconds 15
"$FIXTURE" verify-publication --generation newer --timeout-seconds 2
"$FIXTURE" observe --row recovery-and-identity --timeout-seconds 120
"$FIXTURE" fresh-guarded-request --timeout-seconds 30
"$FIXTURE" observe --row no-replay --timeout-seconds 2
"$FIXTURE" export-redacted --directory "$EVIDENCE_DIR" --timeout-seconds 5
"$FIXTURE" cleanup --timeout-seconds 30
"$FIXTURE" verify-clean --timeout-seconds 5
```

Every operation must stop at its deadline and return a typed outcome. On any
failure, stop that row, export only redacted metadata, then run cleanup and
verify-clean before another run. Each run has an overall **10-minute deadline**;
the fixture owner must install cleanup on exit/signals and supervise its owned
processes. Verify no process, pane, broker, store or disposable directory
survives. Cleanup refusal or unknown ownership blocks another run and goes to
the fixture owner; never broaden deletion targets.

Before publication, require an observed `auth_failed` incident on the exact
current runtime and an actual guarded refusal with `pasted: false` and
`submitted: false`. Preserve that prerequisite proof before evaluating wakes.
After publication, require the full completion proof, an advanced runtime
incarnation/generation, unchanged session/account/conversation, readiness and a
separate successful fresh provider request. Record monotonic event times for
failure, publication, adoption, submission and response; readiness/submission
must not be reported as provider success.

For wake acceptance, repeat with **fresh disposable state** for attached,
detached+empty, detached+nonempty and detached+unobservable composers. The fixture
owner must supply supported controls for these states. Use normal authenticated
mailbox delivery: attached/nonempty/unobservable cases preserve drafts and
record their fixed deferral reasons; detached+empty may submit only after all
normal guards admit it. Then deliver a different message/generation and inspect
the prior bounded reason/timestamp history. Authenticate the intended runtime
for broker status and use its normal mailbox read/ack path to prove consumption
separately from `prompt_submitted`. Check the v5-or-stronger writer fence and
compatible readers **without starting an old writer** against the registry.

For initial-refusal prevention, start another disposable run: complete the
newer publication and the owner's supported barrier/adoption operation before
the first fresh request. Require zero structured authentication refusals and a
successful provider response. If the owner supplies only restart/readiness,
mark prevention UNRUN even when recovery passes. Record unknown-effect probes
as historical evidence and prove no automatic resubmission or replay. Do not
use raw terminal input, `--force`, guard bypasses or production credentials to
fill a missing row.
