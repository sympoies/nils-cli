# Workspace Maintenance Reference

Detailed command and operational reference for contributors maintaining
`nils-cli`. Start with the principles and routine workflow in
[`DEVELOPMENT.md`](../../DEVELOPMENT.md); use this runbook for:

- environment setup
- local test/check execution
- local development validation and CI delivery gates

For runtime dependency details and degradation behavior, see
[`BINARY_DEPENDENCIES.md`](../../BINARY_DEPENDENCIES.md).

## 1. Environment setup

### 1.1 Recommended bootstrap

Run once on a new machine:

```bash
scripts/setup-rust-tooling.sh
```

This installs/updates:

- rustup + cargo
- Rust components: `rustfmt`, `clippy`, `llvm-tools-preview`
- `cargo-nextest`
- `cargo-llvm-cov`

### 1.2 Minimum tools required for local checks

Local check flows require Bash 4.4 or newer. Invoke the checks entrypoint with
that Bash; it uses the same interpreter for nested scripts.

Docs-only checks require:

- `git`
- `npx`
- `python3`

Node.js commands in these checks (`npx` for Markdown lint and the `node` release
tests) run through `scripts/ci/lib/node-scope.sh`. Where `systemd-run --user`
can start a scope, each one runs with `MemoryMax=6G` and no swap, nested under
`NILS_CLI_GATE_SLICE` when a gate sets it. Inside such a gate the scope is
required: if it cannot start, the check fails without running Node. Outside a
gate, for example on macOS or a hosted runner, the command runs unchanged.
Rust tests that launch Node use `nils_test_support::node::command()`, which
applies the same scope and fail-closed rule; do not call `Command::new("node")`
directly.

Tests never run an installed provider CLI found through `PATH`. In unit tests an
unpinned agent binary resolves to a path that cannot exist, and agent-session
integration runs pin `AGENT_SESSION_CODEX_BIN` and `AGENT_SESSION_CLAUDE_BIN` the
same way. A test that needs a provider sets its own stub.

Local fast changed-scope checks also require:

- `python3`
- `cargo` for non-document changes

CI/full parity checks also require:

- `cargo`
- `python3`
- `zsh`
- `rg`
- `cargo-nextest` for workspace checks and package checks that include `nils-agent-session`

Coverage checks also require:

- `cargo-llvm-cov`
- `cargo-nextest`

For optional runtime tools used by individual CLIs, see `BINARY_DEPENDENCIES.md`.

### 1.3 Rust toolchain pin and bump procedure

`rust-toolchain.toml` pins one exact release (`channel = "X.Y.Z"`) and is the only
source of the version. A floating `stable` moved under CI without a change in the
repository, so every place that selects a toolchain names that same release:

- the explicit `toolchain: X.Y.Z` input of each commit-pinned
  `dtolnay/rust-toolchain` step in `.github/workflows/`; every job that runs
  `cargo` or `rustc` installs it explicitly before its first cargo step,
  including the release-preparation and dependabot workflows
- `rustup`, `cargo +channel` and `RUSTUP_TOOLCHAIN` uses in workflows and under
  `scripts/`
- `scripts/setup-rust-tooling.sh`, which reads the channel from the file

The audit reads only the root `rust-toolchain.toml`. Do not add a root
`rust-toolchain` or nested toolchain file: this Cargo workspace uses one release,
and rustup can prefer those files over the root pin. Recursive toolchain-file
discovery is outside this audit's scope so synthetic fixtures and vendored trees
cannot become additional version sources; review additions of these files against
this root-only rule.

`python3 scripts/ci/toolchain-pin-audit.py` fails on a version other than the file's,
on an action ref other than the audited commit, a missing or mismatched toolchain
input, and on a job that runs cargo without the pinned step. It runs in
`--local-fast`, the scoped CI checks and the full checks. It sees cargo only as a command word in a `run:` block, so
a job that reaches cargo only through a script (`cargo-deny-audit.sh`) is not detected.
The audit jobs in `ci.yml`, `full-validation.yml`, `rustsec.yml` and the
`release.yml` validation gate install a prebuilt `cargo-deny` and use Cargo
metadata without compiling workspace code. They use the runner's Cargo.
Revisit this exception if any of these jobs start compiling code.

Bump the toolchain in one reviewed PR that does nothing else:

1. Change the version in `rust-toolchain.toml` and every `toolchain:` input on
   a `dtolnay/rust-toolchain` step, then run the audit; it names any place left
   on the old release.
2. Fix the new compiler and clippy lints in the same PR.
3. Check that tooling reading the `target/` layout still handles it
   (`scripts/ci/lib/target_guard.py` and the test-binary resolvers).
4. Run the Linux gates on the PR head before merge: required CI plus
   `bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast` locally. PR heads skip
   macOS partition tests and macOS Clippy.
5. Merge through the queue. Partition 1 runs Clippy on the new toolchain
   before anything lands, and a failure there dequeues the PR; fix it and queue again.
6. Right after the merge, dispatch the manual full run on `main` so `full_validation`
   runs. It must be green before the next release; if it fails, a fix PR or a revert
   goes first and the release waits.

To update the action implementation independently, review the upstream `master`
commit and its `action.yml`, then replace the commit in every workflow,
`scripts/ci/toolchain-pin-audit.py`, and its fixture test in one PR. Run the audit
and its tests, the release workflow contract test, and the hosted PR checks.
Dependabot ignores this action because numbered upstream refs select a Rust
release rather than an action release; maintainers perform these updates manually.

## 2. Build and quick smoke checks

- Build workspace: `cargo build`
- Example CLI help checks:
  - `cargo run -p nils-cli-template -- --help`
  - `cargo run -p nils-git-scope -- --help`

### 2.1 Codex skill-surface shape checks

`agent-runtime doctor --class skill-surface --product codex` validates
install-map shape only. A passing shape check is not Codex Desktop acceptance;
live acceptance still requires `codex debug prompt-input` in a fresh Codex
Desktop session with `$HOME/.agents` absent and retired skill-related
environment variables unset. Rationale: see the archived plan bundle
`agent-plan-archive:plans/github.com/sympoies/nils-cli/2026-05-23-codex-skill-surface-primitives/`.

### 2.2 `agent-session` coordination changes

Before changing coordination behavior, read the crate-local
[`agent-session` documentation index](../../crates/agent-session/docs/README.md)
and the
[Session Coordination V1 contract](../../crates/agent-session/docs/specs/session-coordination-v1.md).
This repository owns the CLI, automatic presence, work-context, and protocol
contracts. `sympoies/agent-runtime-kit` owns the global agent policy and hook
consumer behavior.

Keep work authorization distinct from collision awareness: default `advisory`
coordination and unmanaged sessions require no claim and never deny work;
`work-context set` only improves overlap metadata; strict claim/admission
semantics apply only to an explicit `enforce` launch. Changes to that boundary
require coupled nils-cli/runtime-kit validation.

### 2.3 Agent- and system-facing CLI UX

Treat agents and system automation as first-class CLI consumers while keeping
interactive text mode clear for humans. For new or touched automation-facing
failures, contributors must:

- preserve the exact versioned schema and evolve it additively within a schema
  version;
- publish a stable machine error code with deterministic exit status;
- expose typed `error.details.retryable`, `error.details.next_action`, and a
  bounded `error.details.recovery` object on recoverable touched paths;
- derive clear text output from the same typed failure model;
- bound and redact diagnostic fields, excluding secrets, raw session IDs,
  absolute local state or project paths, private content, and command dumps;
- require automation to branch on structured fields, never `message` or
  `hint`;
- cover representative failures, field types, exit status, and leakage in
  contract tests.

This contract applies to new or touched automation-facing failures. Existing
CLIs are audited incrementally rather than claiming a workspace-wide migration
is already complete.

## 3. Canonical validation flows

Local development defaults to changed-scope validation. Normal PRs run
affected-scope Linux checks, with a full fallback when the planner cannot
narrow scope. Code merge groups require both macOS partitions (plain nextest for ordinary groups, instrumented for release candidates).
Nightly, manual and release full validation also enforce the coverage floor.
Run full validation locally for CI parity, release preparation, coverage
maintenance, or debugging.

PR pushes keep the affected-package Linux checks. In merge groups, the Linux
`test_suite` job behind the required `test` check uses a workspace-unified
nextest pass for those same affected packages:
`cargo nextest run --profile ci --workspace --all-features -E 'package(=<name>) | ...'`.
`--workspace` resolves dependency features across every workspace member; the
exact package filter limits test execution to the affected packages. This
catches differences such as `serde_json/preserve_order` changing JSON key order
when another member enables it. Package-scoped `--all-features` alone misses
that difference.

The unified selection replaces the queue's scoped nextest pass, so queue tests
execute once. Clippy, binary builds and doctests retain package selection;
Cargo uses the existing target directory and dependency cache. Workspace test
targets still compile, although unrelated package tests do not execute. Required
check names stay unchanged. The queue is the final pre-merge feature-unification
gate; feedback on this class arrives at queue entry rather than on every push.
This keeps added per-push cost within the two-minute budget. Full Linux fallback
and nightly/release validation already run workspace tests. Local-fast package
checks and coverage lanes keep their existing selection and thresholds.

Primary local entrypoint for day-to-day implementation work:

```bash
bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast
```

This runs changed-scope validation against `origin/main` by default:

- documentation-only changes use the docs-only lane
- non-shared crate changes run package-scoped `fmt`, `clippy`, and tests
- shared crates and workspace-level files escalate to the workspace Rust gate
- the cargo-free assertion import audit checks inline and file-based child
  modules before compilation, including literal `#[path]` and `include!` files;
  a child using `use super::*;` must explicitly import each `pretty_assertions`
  macro it calls when that macro is imported by its parent
  (conditional imports do not count as unconditional exemptions)
- the workspace lane runs its tests through `scripts/ci/tempdir-leak-probe.sh`,
  which fails on temp directories the suite leaves behind; see
  `docs/specs/test-temp-directory-policy.md`
- the workspace lane ends with `scripts/ci/test-env-isolation-guard.sh`, which runs
  representative tests under a poisoned environment and fails when they touch it;
  see `docs/specs/test-environment-isolation-policy.md`
- a package-scoped lane does not build binaries another package owns, so a test
  that needs one skips with a reason naming the build command; see
  `bin::sibling_or_skip` in `crates/nils-test-support`. Build the sibling — for
  example `cargo build -p nils-claude-cli --bins` — to run those tests locally.
  A *stale* sibling fails instead of skipping, because an artifact from an
  earlier release is an operator error rather than a property of the run. The
  workspace lane and CI build every default-feature binary, and CI additionally
  sets `NILS_TEST_REQUIRE_SIBLING_BINS=1` so a skip there is a hard failure
  rather than a silent loss of coverage

Override the base ref when needed:

```bash
bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast --base main
```

Use `--plan-only` to inspect the selected validation scope without running it:

```bash
bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast --plan-only
```

The canonical CI/full-check entrypoint remains:

```bash
bash scripts/ci/nils-cli-checks-entrypoint.sh
```

This delegates to `scripts/ci/nils-cli-verification.sh`.
It is what the shared release/nightly full-validation workflow uses for its
`test` and `test_macos` jobs; it is not the default local development loop.
See the [delivery and release flow](delivery-and-releases.md) for lane ownership,
required contexts, recovery and timeouts.

### Integration batches on `next`

The maintainer may approve a small batch of low-risk changes on the persistent
`next` branch to share complete local validation. Changed-scope checks still
belong to each member. Lifecycle, mailbox, credential, and release changes use
individual PRs to `main`; keep other changes with comparable risk out of a
batch. Required hosted checks and branch protections continue to apply.

1. Open one tracking issue per batch. It lists each member with its exact
   head, the reconciliation PR, the frozen head, the gate result, and the
   integration PR; whoever routes the batch keeps it current.
   Select the batch members and record their exact PR head SHAs, with both
   changed-scope validation PASS and designated review PASS on those heads. Resolve review findings
   and check that each member applies to the current integration base before
   admitting it. Changed heads require fresh review and validation.
2. Assign validation to one platform lane per item at a time. Keep Linux
   systemd, cgroup, and containment checks on Linux; use macOS for applicable
   platform checks. A platform result covers only its recorded head and
   command. Follow the host's resource limits and admission policy.
3. Retarget approved member PRs to `next` and merge them through `forge-cli`,
   pinning the expected head and base with `--expected-head` and
   `--expected-base next` and the explicit `--allow-non-default-base` opt-in.
   Recheck review and required checks after retargeting;
   stop if either expectation changes. Record each resulting merge commit and
   its member evidence. Do not bypass branch protection.
4. Freeze the batch at one exact `next` head after the selected members land.
   Stop adding members while it is being validated. Run one canonical complete
   local gate from a clean managed worktree at that head:

   ```bash
   NILS_CLI_TEST_RUNNER=nextest bash scripts/ci/nils-cli-checks-entrypoint.sh
   ```

   Use the shared gate semaphore described below and the host's configured limits.
   A package check, partial run, or a passing member does not establish a
   complete batch PASS.
5. Retain the original terminal outcome, logs, selected scope, counts, and
   source identity. A resource abort or cancelled run is incomplete. On a
   failure, stop promotion and isolate the cause with separately admitted,
   bounded checks or a bisect of batch members. Do not infer a culprit from
   merge order or erase a failed result with a retry.
6. Repair or eject a confirmed culprit through a reviewed successor or revert
   PR to `next`. Never reset or force-push the integration branch. Freeze the
   resulting head again and run its complete gate; earlier results do not
   transfer to that head.
7. Open the integration PR to `main` only at the validated frozen head; do not
   keep a persistent integration PR open between batches. `forge-cli pr create`
   accepts only typed head branches (`chore/<slug>` and the other kinds), so
   cut a `chore/` branch at the exact frozen `next` SHA and open the PR from it.
   The head SHA, not the branch name, is what the gate result and
   `--expected-head` bind. Require review and green hosted `test`,
   `test_containment`, and `cargo-deny (advisories + bans)` checks before an expected-head merge with
   `--expected-base main --keep-branch`.

   If `main` advances and reconciliation is needed, open and review a PR into
   `next` from a `chore/` branch that carries the merge of `main` into `next`,
   with any conflicts resolved there. Merge it using the guarded form in step 3
   with `--expected-head`, `--expected-base next`, `--allow-non-default-base`,
   and `--keep-branch`. Then freeze and validate the new integration head.
   Keep the `next` branch for subsequent batches.
8. Record the promoted integration head and member outcomes in the tracking
   issue and the delivery handoff. A batch merge does not authorize tagging,
   publishing, installing, or deployment; follow the existing release workflow
   when requested.

### Gate resource budgets

Executing code gates, including local-fast and direct required-checks script
calls, share a priority/FIFO semaphore under
`${XDG_STATE_HOME:-$HOME/.local/state}/nils-cli/resources`. The semaphore is
shared across worktrees and repositories using this entrypoint for the same
user on a host. Kernel `flock` ownership and recorded unit quiescence govern admission:
crashed holders and waiters do not require deleting lock files. A crashed
supervisor slot remains unavailable while its scope or services are draining.

If the recorded holder is gone and the slice subtree is empty, admission checks
the descendant cgroups against their systemd units and stops them from the
leaves before stopping the slice. Before each stop, it rechecks emptiness and
the target's cgroup path. Waiting callers print a "still queued" notice with
the holder PID, UTC start time, and priority every five seconds. Diagnostics
also list live queued tickets in admission order with their age in seconds and
priority.

Admission keeps the same ticket and queue position until admitted, cancelled, or
`NILS_CLI_GATE_TIMEOUT_SECONDS` expires. Cancellation or timeout removes the
ticket, so a later invocation gets a new position. This timeout is best-effort:
successful admission can win at the deadline, and lock waits can add delay.
Help, plan-only inspection, and the explicit docs-only lane do not take a slot.

| Knob | Default | Purpose |
| --- | --- | --- |
| `NILS_CLI_GATE_SLOTS` | `1` | Maximum concurrent code gates for the user on this host. |
| `NILS_CLI_GATE_TIMEOUT_SECONDS` | `3600` | Best-effort gate and contained-runner queue timeout in seconds. |
| `NILS_CLI_GATE_UPGRADE_LOCK` | unset | Optional path to a shared lock that protects running gates during host tool upgrades on Linux and macOS. |
| `NILS_CLI_GATE_PRIORITY` | `normal` | `urgent` tickets precede normal tickets; FIFO within each priority. Other values fail before queueing. |
| `NILS_CLI_RUNNER_MAX` | `max(1, min(2, CPU count / 4, MemAvailable / 4 GiB))` | Host contained-runner slots and upper bound on nextest/libtest concurrency; integer division. |
| `CARGO_BUILD_JOBS` | `1` | Cargo compilation concurrency, including coverage compilation; clamped to the runner maximum. |
| `NILS_CLI_GATE_MEMORY_MAX_GIB` | `16` | Linux aggregate hard memory cap per gate. |
| `NILS_CLI_GATE_MEMORY_HIGH_GIB` | `75%` of the hard cap, rounded down, minimum `1` | Linux memory throttle threshold (`12` GiB with defaults). |
| `NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS` | `300` | Linux sustained over-throttle budget; a workload throttled in every sample and stalling on memory for this long is stopped with exit `124` instead of holding the gate. |
| `NILS_CLI_GATE_MIN_AVAILABLE_GIB` | `20` | Linux admission requires at least this much `MemAvailable`; keeps its ticket while waiting. A floor above `MemTotal` fails immediately. |

These defaults intentionally serialize ordinary `agent-hook` finish-line
workloads across checkouts, including small commands. The 16 GiB no-swap cap
and one-hour gate queue reminder interval are the default resource policy. Configure
the shared runner and gate limits together to permit additional concurrency.
If the admission floor exceeds the host's total memory, the wrapper rejects it
before joining the queue; lower the floor and memory caps together on a smaller
dedicated host.

When configured, the gate takes its slot first, then takes shared `flock` locks
on the configured path with `.entry` appended and on the configured path itself,
in that order. It releases the entry lock immediately and holds the main lock
through workload cleanup. An upgrader takes both locks exclusively in the same
order, so new gates wait behind a pending upgrade. The holder passes its PID in
`NILS_CLI_UPGRADE_LOCK_HOLDER` to its children. Nested gates skip both locks
while that PID is live.

Both lock waits share a 2400-second limit, separate from the slot queue timeout.
The gate reports contention at least once a minute and exits before starting work
with status 75 on timeout or 2 if a lock file is unusable.

For an explicitly prioritized invocation, set `NILS_CLI_GATE_PRIORITY=urgent`
on the gate command (for example, `NILS_CLI_GATE_PRIORITY=urgent bash
scripts/ci/nils-cli-checks-entrypoint.sh`). Tickets and admitted slot metadata record the
priority, and holder diagnostics and admission notices display it. Urgent ticket
filenames also sort first for already-running helpers that use lexical queue
ordering, preserving priority across older checkouts. Running
holders are never preempted, and urgent callers satisfy the same memory floor
and slot limits. Existing metadata-free tickets count as normal. Sustained
urgent traffic can delay normal tickets; use priority deliberately.

The default expected peak **budget** for a complete gate is 12–16 GiB,
including compilation, linking, tests, and their contained services. This is a
capacity planning allowance, not a measured guarantee for every toolchain or
coverage build: two runners receive an allowance of about 4 GiB each, with the
remaining space for compilation and filesystem cache. Linux caps aggregate
cgroup-accounted memory at 16 GiB and disables swap for the gate. A workload
that cannot fit fails its own gate. Observe the gate slice's `MemoryPeak` with
`systemctl --user show <slice> -p MemoryPeak` while it runs before increasing
budgets; a failed/collected slice may no longer retain that measurement.

Linux requires cgroup v2 and a working systemd user manager. Each gate runs in a
user scope; contained services join that scope's unique parent slice so user
manager launches are included in the aggregate cap. Both the scope and slice
receive `MemoryHigh`, `MemoryMax`, and `MemorySwapMax=0`; the scope and
contained services also use `OOMPolicy=kill`.
Missing containment fails closed. The outer wrapper stops the slice when the
gate exits, including after a memory failure. On macOS the memory scope and
`MemAvailable` admission floor are documented no-ops; semaphore and Cargo/test
limits still apply. Interrupting the macOS supervisor terminates its workload
process group before releasing admission. This fallback does not change
`agent-hook`'s Linux-only contained-execution support.

The kernel throttles a cgroup over its `memory.high` instead of failing it, so
a build that cannot fit can run for hours while holding its gate. While a
Linux gate workload runs, the wrapper samples the `high` counter of the
workload's `memory.events` and of its slice's `memory.events`, and the full
memory stall total of `memory.pressure`. The `high` counter counts throttle
events, page cache included, so a progressing cache-bound build raises it too;
the counter alone is not a stall signal.

The wrapper stops the workload's process group and exits `124` only when the
counter keeps rising across consecutive samples for
`NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS` seconds and the full memory stall
fraction over the trailing window of that length is at least 20%
(`PSI_STALL_FRACTION`); measuring the trailing window keeps a long
progressing streak from diluting a sudden thrash. The message names the cap,
the measured stall fraction, and the override variables.

A build progressing over the cap keeps its own exit status, and a build under
the cap is unaffected. When `memory.pressure` is unreadable the monitor stays
passive instead of trusting the counter alone, because the counter cannot
separate a progressing cache-bound build from thrashing; missing or
unreadable `memory.events` files also leave the monitor passive, and macOS
keeps its documented no-op. A dead gate supervisor stops the workload group
and exits `125` rather than leaving it holding the gate slot.

Before starting the workload, the inner gate worker writes a JSON resource
receipt to a unique `gate-<id>.json` in `NILS_CLI_RESOURCE_STATE_DIR` and prints
the same receipt to stderr. The workload receives its path through the internal
`NILS_CLI_GATE_RECEIPT` variable. Receipts remain until the operator archives or
removes them; the gate does not prune them. Receipt emission is diagnostic:
write or logging failures produce a best-effort warning and do not prevent
workload launch or replace a slice-setup error. The receipt schema is
`nils-cli.gate-resources.v1`:

| Field | Meaning |
| --- | --- |
| `requested.memory_max_bytes`, `requested.memory_swap_max_bytes` | Configured memory cap in bytes and requested swap cap (zero). |
| `effective.memory_max`, `effective.memory_swap_max` | Observed `memory.max` and `memory.swap.max`; `status` is `limited`, `unlimited`, or `unavailable`. `bytes` is an integer only for `limited`, otherwise null. Kernel `max` means `unlimited`. |
| `effective.<limit>.local` | Direct executing-cgroup observation, before ancestor constraints, with the same status/bytes semantics. |
| `effective.<limit>.file`, `effective.<limit>.limiting_ancestor_levels` | Source filename and distance to the constraining ancestor (zero for the executing cgroup). An unavailable ancestor uses its distance here. |
| `effective.<limit>.reason` | Typed unavailable reason: `file_missing`, `file_unreadable`, `invalid_value`, `membership_missing`, `membership_unreadable`, `membership_invalid`, `invalid_cgroup_path`, `cgroup_v1`, or `non_linux`. |
| `mismatch` | True if any observed limit differs from its request (including unlimited); false if both match; null if readback is incomplete and no mismatch is proven. It is diagnostic and does not change workload exit status. |
| `cgroup_version`, `source`, `ancestor_scope` | Detected hierarchy version (null on non-Linux or unreadable/invalid membership), membership source `/proc/self/cgroup`, and `visible` ancestor scope. Raw cgroup identities are omitted. |

Readback runs inside the executing scope after slice configuration, using its
own `/proc/self/cgroup`, never the launching supervisor's membership. Effective
values are the minimum finite limits across that cgroup and its visible
ancestors, including a mounted delegated root when it exposes limit files.
Missing ancestor-root files are skipped because cgroup v2's global root has
no resource limit files.

An unreadable required file makes that limit unavailable rather than replacing
it with the request. Ancestors hidden by a cgroup namespace are outside this
observation. On cgroup v1 and non-Linux systems no effective values are
claimed. Hybrid v1/v2 hierarchies are untested; if unified membership exists
but a controller remains in v1, missing v2 files are reported as unavailable.
The receipt does not add an outer cap or alter admission, cleanup,
runner counts, or the gate-owned scope/slice budget.

Use consistent semaphore and runner settings across callers on the same host.
For example, on a host with capacity reserved for two gates:

```bash
NILS_CLI_GATE_SLOTS=2 NILS_CLI_RUNNER_MAX=2 \
  NILS_CLI_GATE_MEMORY_MAX_GIB=16 CARGO_BUILD_JOBS=1 \
  bash scripts/ci/nils-cli-checks-entrypoint.sh
```

Budget at least `gate slots × memory cap`, plus capacity for interactive work.
The runner cap is shared across gates; raising gate slots does not multiply it.
With a cap of at least two, one slot is reserved for admitted-gate children;
ordinary contained commands use the remaining slots. This prevents queued outer
gates from consuming all capacity needed by an admitted gate. Gate children
prefer the reserved slot and may also use any free ordinary slot, preserving
the total cap. A complete gate already inside a contained runner requires
`NILS_CLI_RUNNER_MAX` of at least two and fails immediately otherwise. Use
`NEXTEST_TEST_THREADS=1` with a runner cap of two for a nested gate with one
test workload at a time.
On a host with fewer than eight CPUs, the derived runner maximum is one;
set `NILS_CLI_RUNNER_MAX=2` explicitly when a finish-line contained command
must run a complete gate, while retaining a lower test-thread setting.
For two gates that themselves run as contained commands, a runner cap of four
allows both outer units and their child workloads; keep
`NEXTEST_TEST_THREADS=2`, `RUST_TEST_THREADS=2`, and `CARGO_BUILD_JOBS=1`
to preserve each gate's conservative workload concurrency.
Caller `NEXTEST_TEST_THREADS` and `RUST_TEST_THREADS` values can lower test
concurrency; the wrapper clamps higher values to the runner maximum.
`NILS_CLI_RESOURCE_STATE_DIR` is the resolved host lock directory propagated to
contained runners, so test fixtures changing `HOME` or `XDG_STATE_HOME` cannot
create independent pools. Keep that directory consistent across callers.
`NILS_CLI_GATE_ACTIVE`, `NILS_CLI_GATE_SLICE`, and
`NILS_CLI_CONTAINED_RUNNER_ACTIVE` are internal wrapper state;
ordinary callers should leave them unset.
`NILS_CLI_LOCAL_FAST_PLAN` is an internal one-use planning handoff, removed
before checks run; local-fast resolves docs-only, no-change and usage-error
paths before entering the complete-gate queue.

The dedicated hosted CI lanes explicitly use two runners. Linux uses a smaller
reservation (2 GiB available at admission, 12 GiB hard cap), leaving room for
the operating system within the [standard hosted runner resources](https://docs.github.com/en/actions/reference/runners/github-hosted-runners). Adjust the
memory floor and cap together for smaller dedicated runners, rather than
turning off containment. Raw Cargo invocations are outside gate admission;
use the entrypoint for complete validation.

### 3.1 Docs-only changes fast path

If all changed files are documentation-only (`*.md`, `docs/**`, `crates/*/docs/**`, root docs like `README.md` and `DEVELOPMENT.md`):

```bash
bash scripts/ci/nils-cli-checks-entrypoint.sh --docs-only
```

The docs-only entrypoint additionally runs the CLI output contract lint
(`docs/specs/cli-output-contract-v1.md`) so envelope and exit-code drift gets
caught even on PRs that only touch documentation:

```bash
bash scripts/ci/cli-output-contract-lint.sh --strict
```

The lint has a self-test under
`scripts/ci/tests/cli-output-contract-lint.test.sh` that exercises every
regression class against synthetic fixtures.

In CI, the `changes` job runs `scripts/ci/detect-docs-only.sh` (sharing the
`scripts/ci/lib/doc_classify.py` classifier with the local-fast planner). When
every changed file is documentation, the Linux `test_suite` job runs `--docs-only`.
Dependency policy still runs, and the containment job reports success with its
Rust steps skipped. The queue invokes the trusted scope planner on its combined
tree even for docs or release changes. Code and release groups also run
macOS Clippy in partition 1. PRs and prose-only groups skip this check.

### 3.2 Local fast changed-scope checks

For most local implementation loops:

```bash
bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast
```

Workspace checks and package checks that include `nils-agent-session` require
`cargo-nextest`. For other package checks, the local fast gate auto-selects
`cargo nextest` when available and falls back to `cargo test`.

The local fast gate is conservative. Changes to `nils-common`, `nils-term`,
`nils-test-support`, root manifests, CI scripts, completions, `.agents/`,
`.github/`, or other workspace-level paths use a workspace Rust gate because
package-scoped checks can miss reverse-dependency breakage.

For non-shared crate changes, the selected set includes changed packages and
all transitive workspace reverse dependents from offline, locked Cargo metadata
with all features enabled. Normal, dev, build and target-specific dependencies
participate; traversal can pass through external packages, which are excluded
from the selected set. Binary coupling also expands this
closure. The plan prints each selected package and its inclusion reasons.
Any Cargo manifest or lockfile, toolchain file, `.cargo/` configuration, or
build-script change uses the workspace lane; documentation-only routing stays
the same. The full-check entrypoint and merge gates are unchanged.

Tests can run another package's binary from `target/<profile>` through
`nils_test_support::bin` or `nils_test_support::cmd`, and Cargo builds only the
selected packages' binaries. Before running tests, the package lane also builds
each binary that the selected packages' sources name in a `resolve`,
`resolve_optional`, `run_resolved`, `sibling_or_skip`, or `required_sibling`
call. It prints these as `LOCAL_FAST_SIBLING_PACKAGE` lines with reasons, and
does not lint or test those packages.

Lanes that share one `CARGO_TARGET_DIR` can overwrite the executables a running
gate is testing. Once the tests are built, the gate records the size and
modification time of every executable under `<target>/debug` and
`<target>/debug/deps`, and re-checks them after each test step, including when a
test fails. A package selection does this per package, so one package's solo
build is never mistaken for a replacement. Under a shared target, a rewritten or
removed executable fails the gate with `error: shared target replaced during the
gate`, naming each path and the gate step whose window the change appeared in,
alongside any product test failure.

A `CARGO_TARGET_DIR` equal to the recorded build directory of the current
managed worktree belongs to that worktree alone: a rewrite there is an in-gate
relink (a build script rerun between snapshot and verify relinking an
executable), reported as a warning with the same paths and step instead of
refused. Give concurrent lanes separate target directories (for example, one per
managed worktree); the cost is one build tree of disk per worktree, reclaimed
when the worktree is removed. `scripts/ci/lib/target_guard.py` implements the
check, and only `--local-fast` runs it.

### 3.3 Full checks (CI gate / optional local parity)

```bash
NILS_CLI_TEST_RUNNER=nextest bash scripts/ci/nils-cli-checks-entrypoint.sh
```

Notes:

- The default `nextest` mode runs `cargo nextest run --profile ci --workspace`.
- Gate nextest runs (including coverage and the leak probe) write JUnit to
  `NILS_CLI_REPORT_DIR/nextest/ci/junit.xml` and recorded history under
  `NILS_CLI_REPORT_DIR/history`. Set `NILS_CLI_REPORT_DIR` to an owner artifact
  directory outside both the worktree's `target/` and `CARGO_TARGET_DIR`.
  Without an override, each invocation gets a unique directory under
  `${XDG_STATE_HOME:-$HOME/.local/state}/nils-cli/reports/<checkout-key>/`;
  the gate prints the selected directory. CI sets the override under
  `runner.temp` and publishes/uploads that report, including failed test runs.
  Baseline scoped coverage uses the `baseline/` subdirectory so its report does
  not replace the candidate's report. These paths are independent of Cargo's
  build cache. Raw nextest commands retain nextest's default report location.
- The `ci` profile terminates a test that is still running after 10 minutes
  (`slow-timeout` in `.config/nextest.toml`) and reports it as `TIMEOUT`, so a
  hung test fails the run instead of holding it. The same bound applies to the
  `llvm-cov` runner and to the local fast gate when it runs nextest. Give a
  test that legitimately needs longer its own override there.
- Because doctests are not included in nextest, the entrypoint also runs
  `cargo test --workspace --doc` when `NILS_CLI_TEST_RUNNER=nextest`.
- `NILS_CLI_SKIP_DOCTESTS=1` skips that doc run in both the `nextest` and
  `llvm-cov` runner modes. The scoped checks honor it; it does not
  affect the trailing doc run of `--with-coverage`.
- `NILS_CLI_NEXTEST_PARTITION=count:M/N` runs only that nextest partition; no
  audit, script test, fmt, clippy, doc test or floor runs. With `nextest` it is a
  plain run that writes no coverage data. With `llvm-cov` it is instrumented and
  writes its LCOV report. CI sets it on `test_macos_partition`: `nextest` for
  ordinary merge groups, `llvm-cov` otherwise, with the reports merged by
  `scripts/ci/merge-lcov.py`.

### 3.4 Full coverage flow (CI gate / explicit local parity)

The full coverage gate is mandatory for nightly, manual full CI and releases
(total workspace line coverage stays `>= 85.00%`). The shared
`.github/workflows/full-validation.yml` runs full Linux tests and doctests,
Linux containment and dependency policy alongside full instrumented macOS
tests. Two `test_macos_partition` jobs run the instrumented tests
(`NILS_CLI_TEST_RUNNER=llvm-cov`) and `test_macos` merges their LCOV reports and
enforces the floor; `coverage` requires the merged nonempty LCOV and publishes
the summary. The final gate
requires every lane to succeed. Release builds cannot start before that gate
passes on the exact tagged SHA.

Full coverage selects `--workspace` with Cargo's default features to match
the release build. This excludes the `nils-markdown` targets gated by
`bin-cli` (`md-render` and `md_render_bin`) and `test-support` (`golden_smoke`).
Scoped coverage selects packages with `-p … --all-features` to exercise their
opt-in targets. It includes all three when it selects `nils-markdown` and
excludes unselected workspace packages from the coverage report.

Cargo unifies dependency features across the selected packages. Adding
`nils-github-app-cli` to the Markdown-only all-features selection enabled
`clap/env` in locked resolution for Linux x86_64 and macOS arm64 and kept the
same eligible Markdown targets. Instrumented Linux discovery listed 34
Markdown tests with defaults and 46 with all features, with the same 34
library test identities in both. These measurements cover Markdown discovery
on Linux and dependency resolution on both targets. Workspace-wide compiled
inventory, macOS test execution, and LCOV percentages were outside the
probe's scope. See the [measurement and reproduction commands](https://github.com/sympoies/nils-cli/issues/2676#issuecomment-7069961668).

Compare coverage within its own inventory. The full gate applies the 85%
workspace line floor. The scoped ratchet uses the same selection for the
immutable base and candidate commits and compares their integer covered and
total line counts by cross multiplication.

PR and merge-group tests use affected-scope Linux checks with a full Linux
fallback. Code and release merge groups run affected-package
Clippy in macOS partition 1 with `--all-targets --all-features -- -D warnings`,
including integration test crates. It uses workspace scope on uncertain or
empty selection. PRs and prose-only merge groups skip this step.

The [required contexts](delivery-and-releases.md#required-checks-and-migration)
include `test`, which passes only when `changes` and `test_suite` succeeded.
`test_suite` waits for the shared validation gate to accept the exact
merge-group commit. That gate requires both macOS partitions, including Clippy in
partition 1, for every non-prose or release group. Ordinary groups run them
plain; only release candidates and scheduled, manual and tag runs are
instrumented and enforce the coverage floor.
The maintainer applies the ruleset migration
in the [delivery flow](delivery-and-releases.md), which also lists the
[job time limits](delivery-and-releases.md#time-limits).
See [the CI consumption contract](../specs/affected-scope-ci-consumption-v1.md)
for candidate bindings and receipts.

CI gives unacquired macOS jobs one retry in the same workflow attempt
for nightly or manual validation on main and for a stable release tag. A merge
group gets up to three retry waves (`_retry`, `_retry2`, `_retry3`), each after a
short backoff, because one capacity miss otherwise ejects every queued pull
request (issue #4760). Each partition is planned and retried on its own, so
neither waits for the other one to end.

A plan reads the current attempt through the Actions and Checks APIs. It retries
only a cancelled expected job on the exact commit with zero steps, `runner_id=0`,
an empty runner name, and GitHub's exact runner-acquisition failure annotation.
A real failure, timeout, ordinary cancellation, or missing evidence blocks that
partition's retry. Each retried job repeats the same validation. When
`NILS_MACOS_RUNNER` selects a self-hosted runner, each wave moves the partition
to the other pool. The macOS gate requires success for each selected job,
including every requested retry, before coverage can proceed.

The same retry limit covers a runner set-up failure: a job on the exact event
commit whose only failed step is `Set up job` or `Set up runner`, with no user
step run, and whose failure annotations full-match an allowlisted set-up error.
The allowlist holds the action-manifest load failure from a corrupt download
([issue #4020](https://github.com/sympoies/nils-cli/issues/4020)) and, on a
self-hosted runner only, the admission refusal that exits 78
([issue #4913](https://github.com/sympoies/nils-cli/issues/4913)). The comparison is an exact full-message match, never a
substring search. An unknown annotation, a failure in any user step or missing
evidence blocks this retry as they block the capacity retry.
The run summary names the matched set-up error so a reviewer can tell it from
a capacity miss, and a set-up failure in the last allowed wave reports
`set-up error, retries exhausted`.

The run summary shows the retry limit (three in a merge group, otherwise one)
and reports `capacity, retries exhausted` if the last allowed wave also misses
capacity. The merge queue's [gate wait and check timeout](delivery-and-releases.md#time-limits)
bound how many waves can finish; each unacquired wave can wait 15 to 40 minutes. After exhaustion, the maintainer can re-enqueue when
capacity recovers. For the first natural recovery, compare the run summary
and API jobs with the required `test` check or nightly report, and confirm the
check stayed pending for the same queue entry and commit during retry.
[Capacity evidence and design](https://github.com/sympoies/nils-cli/issues/3982).

Normal local development does not need to run coverage before opening a PR:

```bash
NILS_CLI_TEST_RUNNER=nextest \
  bash scripts/ci/nils-cli-checks-entrypoint.sh --with-coverage
```

`--with-coverage` runs, after the full check stack:

```bash
mkdir -p target/coverage
cargo llvm-cov nextest --profile ci --workspace --lcov --output-path target/coverage/lcov.info --fail-under-lines 85
bash scripts/ci/coverage-summary.sh target/coverage/lcov.info
cargo test --workspace --doc
```

Use the default threshold for CI parity. To run a stricter local check, override
the threshold:

```bash
NILS_CLI_COVERAGE_FAIL_UNDER_LINES=90 bash scripts/ci/nils-cli-checks-entrypoint.sh --with-coverage
```

## 4. Full checks included by the CI entrypoint

The entrypoint runs the cargo-free
test shell portability audit before selecting a validation mode, including
PR affected plans, local-fast and docs-only. Static inspection avoids adding
a macOS runner to every PR.
Gated re-entry and nested affected-plan execution run the audit again; the
script suite also scans the current tree, so those paths incur repeated scans.
Run it directly with:

```bash
python3 scripts/ci/test-shell-portability-audit.py
python3 scripts/ci/tests/test-shell-portability-audit.test.py
```

It scans UTF-8 test sources and fixtures under directories named
`tests`, `fixtures` or `testdata`, standalone
`*.test.sh`/`*.test.py`/`*.test.cjs`/`*_test.rs`/`tests.rs`
files, and Rust source from its first standalone `#[cfg(test)]` onward.
Build/cache directories, symlinks, binary data, and the audit's own synthetic
rule-definition test are excluded.

Known rejected forms include short-option clusters, attached arguments and
options after other flags: `stat -c%a`/`-Lc`/`--format`,
`sed -E -i`/`-ie`/`--in-place`,
`readlink -fn`/`--canonicalize`,
`date -u -d`/`-d@123`/`--date`,
`grep -oP`/`--perl-regexp` and
`xargs -0r`/`--no-run-if-empty`.
An explicit `--` ends option matching.

Use portable commands; for sed, an explicit empty suffix (`sed -i ''`) or
a dot-prefixed backup suffix (`sed -i.bak` or `sed -i .bak`) passes.
When OS variants require a fallback, suppress the expected first-command
error and run the other form on failure, for example
`stat -c '%a' "$file" 2>/dev/null || stat -f '%Lp' "$file"`
for GNU/Linux and macOS BSD stat.

Add reviewed exceptions to
`scripts/ci/test-shell-portability-allowlist.json`: each entry names the
exact repository-relative `path`, one-based `line_number`, full
`line`, `kind` and `reason`.
The `fallback` kind also requires an exact `context` containing the
fallback (possibly several lines), anchored at that numbered occurrence.
Moving, removing or copying the command outside that context fails the audit.
The `classifier-input` kind is only for strings passed as data to a
shell-policy classifier and never executed. Do not exclude entire classifier
files. Missing or changed matches fail as stale exceptions.

This is a known-pattern text check, not a shell parser or proof of portability:
it does not follow generated/dynamically assembled commands or indirect test
module imports. Real macOS release validation remains required.

`bash scripts/ci/nils-cli-checks-entrypoint.sh` includes the checks below. It
first runs `test-shell-portability-audit.py` and `fixture-isolation-audit.py`
itself, then `scripts/ci/nils-cli-verification.sh`, whose `run` lines give the
rest of the list and its order.

- `python3 scripts/ci/fixture-isolation-audit.py` and
  `python3 scripts/ci/tests/fixture-isolation-audit.test.py`
- `python3 scripts/ci/devlog-check.py` and `python3 scripts/ci/tests/devlog-policy.test.py`
- `bash scripts/ci/docs-placement-audit.sh --strict`
- `bash scripts/ci/docs-hygiene-audit.sh --strict`
- `bash scripts/ci/docs-prose-audit.sh --strict`
- `bash scripts/ci/markdownlint-audit.sh --strict`
- `bash scripts/ci/cli-output-contract-lint.sh --strict`
- `bash scripts/ci/forge-cli-fixture-lint.sh --strict`
- `python3 scripts/ci/public-boundary-audit.py` (committed credentials and absolute
  user-home paths; exact exempt paths and placeholder users, each with a reason,
  live in `scripts/ci/public-boundary-allowlist.tsv`)
- `bash scripts/ci/own-compat-audit.sh`
- Gate resource and report tests: `python3 scripts/ci/tests/<name>.test.py` for
  `gate-resources`, `gate-stale-slice`, `gate-effective-limits`, `gate-throttle`
  and `gate-reports`
- Merge-plan tests: `python3 scripts/ci/tests/<name>.test.py` for `merge-plan-ci`,
  `merge-plan-ci-repairs`, `merge-plan-ci-snapshot`, `merge-plan-metadata` and
  `merge-plan-policy`
- Coverage tests: `merge-lcov.test.py`, `scoped-coverage-ratchet.test.py`,
  `prune-corrupt-profraw.test.sh` and `partition-report-switch.test.sh` in
  `scripts/ci/tests/`
- Build and test environment tests: `ci-build-guard.test.sh`, `test-env.test.sh`
  and `test-env-isolation-guard.test.sh` in `scripts/ci/tests/`
- `bash scripts/ci/tests/node-scope.test.sh`
- `bash scripts/ci/tests/install-local-release-binaries.test.sh`
- `bash scripts/ci/tests/completion-freshness-audit.test.sh`
- `bash scripts/ci/tests/completion-flag-parity-audit.test.sh`
- `bash scripts/ci/tests/local-fast-checks.test.sh`
- `bash scripts/ci/tests/detect-docs-only.test.sh`
- `bash scripts/ci/tests/detect-release-only.test.sh`
- `node scripts/ci/tests/release-ci-gate.test.cjs`
- `node scripts/ci/tests/release-macos-retry.test.cjs`
- `node scripts/ci/tests/release-tap-update.test.cjs`
- `node scripts/ci/tests/peekaboo-release-check.test.cjs`
- `node scripts/ci/tests/full-validation-gate.test.cjs`
- `node scripts/ci/tests/macos-runner-capacity.test.cjs`
- `node scripts/ci/tests/nightly-tracker.test.cjs`
- `python3 scripts/ci/tests/slow-test-ratchet.test.py` and `python3 scripts/ci/slow-test-ratchet.py --check-baseline`
  (advisory slow-test ratchet; `scripts/ci/slow-test-baseline.tsv` may only shrink)
- `python3 scripts/ci/tests/delivery-workflow.test.py`
- `python3 scripts/ci/tests/cargo-deny-audit.test.py`
- `node scripts/ci/tests/rustsec.test.cjs`
- `python3 scripts/ci/tests/macos-clippy.test.py` (queue scope and compile/lint-only contract)
- `python3 scripts/ci/tests/macos-partition-slots.test.py`
- `python3 scripts/ci/tests/macos-seat-cache.test.py`
- `bash scripts/ci/tests/dependabot-third-party-workflow-contract.test.sh`
- `bash scripts/ci/tests/release-workflow-contract.test.sh`
- `bash scripts/ci/tests/shared-helper-adoption-audit.test.sh`
- `bash scripts/ci/tests/publish-order-audit.test.sh`
- `bash scripts/ci/tests/release-crates-publish.test.sh`
- `bash scripts/ci/tests/docs-hygiene-audit.test.sh`
- `bash scripts/ci/tests/own-compat-audit.test.sh`
- `bash scripts/ci/tests/workspace-test-stale-audit.test.sh`
- `python3 scripts/ci/tests/assert-import-audit.test.py`
- `python3 scripts/ci/tests/public-boundary-audit.test.py`
- `python3 scripts/ci/toolchain-pin-audit.py` and
  `python3 scripts/ci/tests/toolchain-pin-audit.test.py` (see section 1.3)
- `bash scripts/ci/tests/file-size-audit.test.sh`
- `bash scripts/ci/tests/docs-prose-audit.test.sh`
- `bash scripts/ci/tests/prepare-private-release-workflow.test.sh`
- `bash scripts/ci/tests/prepare-release-bump.test.sh`
- `bash scripts/ci/test-stale-audit.sh --strict`
- `python3 scripts/ci/assert-import-audit.py`
- `bash scripts/ci/file-size-audit.sh --strict` (see the file-size ratchet below)
- `bash scripts/ci/docs-prose-audit.sh --strict`
- `bash scripts/ci/workspace-version-lockstep.sh --strict`
- `bash scripts/ci/crate-naming-audit.sh`
- `bash scripts/ci/publish-order-audit.sh --strict`
- `bash scripts/ci/third-party-artifacts-audit.sh --strict`
- `bash scripts/ci/completion-asset-audit.sh --strict`
- `bash scripts/ci/completion-freshness-audit.sh`
- `bash scripts/ci/completion-flag-parity-audit.sh`
- `zsh -f tests/zsh/completion.test.zsh`
- `cargo fmt --all -- --check`
- `cargo clippy --all-targets --all-features -- -D warnings`
- `cargo nextest run --profile ci --workspace`
- `cargo test --workspace --doc`

### File-size ratchet

`scripts/ci/file-size-audit.sh` limits each tracked `crates/**/*.rs` file to
2,000 implementation lines and 3,000 test lines. Test lines are the lines of
top-level `#[cfg(test)]` items and `#[cfg(all(..))]` items with `test` as one
of the top-level `all` arguments (in any position), plus whole files
under `tests/` or `benches/` and files reached through an out-of-line
`#[cfg(test)] mod x;`. An item ends at its first `;` or `{` outside `(..)` and
`[..]`. Comments and literals are skipped when matching braces.

Files already over a limit are recorded in
`scripts/ci/file-size-baseline.tsv` (`path<TAB>kind<TAB>lines`). Strict mode
fails when:

- a file without a baseline row is over a limit;
- a baselined file grew outside the test consolidation exception below;
- a baseline row is stale: the file is gone, is now within its limit, or shrank.
- the per-kind sum of baseline values, excluding eligible test growth, rose against the merge base with
  `origin/main` (override with `--base <ref>`). A rename may move its row to the
  new path, but cannot raise the total. When the change set modifies
  `scripts/ci/lib/rust_file_size.py`, the combined implementation-plus-test sum
  is compared instead, so a measurement-rule change may move lines between
  kinds but still cannot raise the total.

When a PR shrinks or removes an over-limit file, refresh the baseline in the same
PR with `bash scripts/ci/file-size-audit.sh --update-baseline` and commit it.

An existing `test` row may grow when the crate has strictly fewer test lines
than at the merge base. The audit counts all tracked Rust sources in that crate
on both sides, including below-limit files, inline tests, benches and nested
test modules. For example, adding 10 lines to a listed test file requires
removing at least 11 elsewhere in the crate. A reduction in a different crate
does not count. Refreshing the baseline cannot grant the exception. Only the
eligible row's increase is excluded from the test baseline total. A change to
the measurement rules retains the combined-total check.

Implementation rows and other test rows must stay at or below their limits.
When adding code to those files, use one of the following approaches.

- **New module file.** Put the new implementation and its unit tests in a new
  file. A new file has no baseline row and can grow up to the limits. The `mod`
  declaration and the call sites still count against the baselined file, so
  offset them with removals there, or declare the module from a parent file
  without a baseline row.
- **Equal move-out.** Move at least as many lines out of the same file as the
  change adds, then refresh the baseline.

Run `bash scripts/ci/file-size-audit.sh --strict` before pushing; it needs no
compile. CI audits the PR's merge result each time it runs, so a PR opened
before the ratchet merged fails on its next push or re-run.

### Markdown prose-run ratchet

`scripts/ci/docs-prose-audit.sh` checks tracked Markdown outside `docs/devlog/`
and the generated third-party notices. A prose run is consecutive nonblank
lines outside fenced code; table rows, headings, and HTML comment lines end a
run, and list markers begin a new run. Runs longer than 12 lines are recorded
per file in `scripts/ci/docs-prose-baseline.tsv`
(`path<TAB>runs_over_limit<TAB>longest_run`). Strict mode rejects new or grown
rows, stale rows, and an increase in summed baseline runs from the merge base.
Refresh improvements with `bash scripts/ci/docs-prose-audit.sh
--update-baseline` and commit the baseline in the same PR.

## 4.1 Supply-chain audit (cargo-deny)

The required `cargo-deny (advisories + bans)` check compares each PR or combined
merge group with its base. Changes to `Cargo.lock`, any `Cargo.toml`, or
`deny.toml` make all unaccepted RustSec vulnerabilities and unsound advisories
blocking, even if the change involves a different dependency. Otherwise CI
shows a warning and the change can merge. Missing or failed change detection
selects the full blocking check. An unreadable audit or tool failure fails CI.

A new duplicate crate version always blocks. The `[bans]` skip list records
specific versions needed during upstream transitions. Each exception needs a
reason. An advisory exception in `[advisories].ignore` needs an `id` and a
`reason` ending with a space and `until YYYY-MM-DD`. It expires at midnight UTC at the
start of that date. Full validation and the release gate enforce both checks.
The release gate runs a fresh audit even when it reuses validation.

Run the full audit locally with Python 3.11+ and `cargo-deny` installed
(`cargo install cargo-deny --locked` or `brew install cargo-deny`).

```bash
bash scripts/ci/cargo-deny-audit.sh
```

[The scheduled check](../../.github/workflows/rustsec.yml) audits `main` every
six hours. A vulnerable version can remain on `main` while the fix is pending.
For each new advisory the workflow opens one `priority::p1` issue with the
package, fixed versions, affected workspace crates, CVSS severity and UTC
deadline. Keep the issue marker when editing the description. Closed issues
also count toward deduplication. High and Critical advisories are due
**24 hours** after opening. All others, including unrated advisories, are due
**72 hours** after opening. A maintainer decides what to do after the deadline.
A failed check reports an error in the workflow run and its summary.

## 5. Additional checks when completion assets change

When completion/alias assets are changed, also run:

- `zsh -n completions/zsh/_<cli>`
- `bash -n completions/bash/<cli>`

Canonical completion policy and validation workflow:

- `docs/runbooks/cli-completion-development-standard.md`

## 6. Generated artifacts

Regenerate third-party license/notice artifacts after dependency or metadata
changes:

```bash
bash scripts/generate-third-party-artifacts.sh --write
```

Verify the generated artifacts are current before delivery:

```bash
bash scripts/generate-third-party-artifacts.sh --check
```

The artifact contract is documented in
`docs/specs/third-party-artifacts-contract-v1.md`.

### 6.1 Dependabot bumps

Every Dependabot cargo bump rewrites `Cargo.lock`, which drifts both artifacts
and fails the strict third-party audit. Two workflows handle that
automatically, split so that the privileged half never touches pull-request
content:

- `.github/workflows/dependabot-third-party-artifacts.yml` runs unprivileged on
  `pull_request` — no secrets, read-only token. It is the only place that
  executes anything from the bump, and it publishes the regenerated files as
  the `third-party-refresh` artifact.
- `.github/workflows/dependabot-third-party-apply.yml` runs privileged on
  `workflow_run`. It checks out nothing, commits the two artifact paths onto the
  Dependabot branch through the Git Data API, and squash merges
  `dependabot/cargo/cargo-minor-patch-*` once the `CI` workflow concludes
  success on that exact commit. Major-version and security bumps are refreshed
  but never auto-merged.

The artifact is untrusted input, so the applying workflow never executes it: it
writes only the two known paths, only onto the branch the run belongs to, and
only while that branch head still matches the commit the refresh was generated
for. CI then re-runs the strict audit on the resulting commit, and the merge
gate requires that run to pass.

The applying workflow requires two repository secrets, `BOT_APP_ID` and
`BOT_APP_PRIVATE_KEY`, for a GitHub App installed on this repository with
`Contents: read and write`, `Pull requests: read and write`, and
`Actions: read`. The App token is mandatory rather than a convenience: a commit
made with the default `GITHUB_TOKEN` does not start a new workflow run, so the
refreshed commit would carry no CI results and could never be shown green.
Without the secrets the applying workflow fails fast. For manual recovery,
check out the Dependabot branch in a managed worktree, regenerate and verify
the artifacts, then deliver the artifact-only change through the normal PR
workflow:

```bash
bash scripts/generate-third-party-artifacts.sh --write
bash scripts/generate-third-party-artifacts.sh --check
git diff --check
git diff -- THIRD_PARTY_LICENSES.md THIRD_PARTY_NOTICES.md
```

Stage only `THIRD_PARTY_LICENSES.md` and `THIRD_PARTY_NOTICES.md`, commit the
refresh with `semantic-commit`, and update the existing Dependabot PR through
the normal delivery workflow. CI must pass on the refreshed head before it is
merged. Do not use this recovery path to merge a major-version or security bump
without its required review.

## 7. Test conventions

- In Rust tests, prefer `pretty_assertions::{assert_eq, assert_ne}` for readable diffs.

## 8. CLI version policy

- Every user-facing CLI must expose root `-V, --version`.
- For clap-based CLIs, set `#[command(version)]` on the root `Parser`.
- `--help` output should show `-V, --version`.

## 9. Local install, release, and publishing

### 9.1 Local release install helper

Build and install the default release inventory into `~/.local/nils-cli/bin`:

```bash
./scripts/install-local-release-binaries.sh
```

Install only one binary when you are smoke-checking a focused change:

```bash
./scripts/install-local-release-binaries.sh --bin git-scope
```

Add the install directory to `PATH` when needed:

```bash
export PATH="$HOME/.local/nils-cli/bin:$PATH"
```

### 9.2 GitHub release packaging

Release tags matching `v*` trigger `.github/workflows/release.yml`. The workflow
first authorizes the invocation, then requires full Linux and macOS tests,
containment, dependency policy and 85% coverage: a fresh run on the exact tagged
commit, or verified reuse of a complete successful merge-group full validation
at the same commit or an identical tree
(`.github/scripts/release-validation-reuse.cjs`). Only that admits release
builds; ordinary PR or scoped queue checks cannot substitute. It then builds exactly three release tarballs: Linux x86_64/aarch64 and macOS
aarch64. Intel macOS release artifacts are no longer supported.

Both Linux targets use Ubuntu 24.04 runners and support glibc 2.39 or newer.
Before artifact upload,
[the glibc gate](../../scripts/ci/check-release-glibc.py) checks every packaged
Linux binary with `readelf --version-info` and rejects symbol requirements newer
than its single declared glibc baseline.

Release tarballs include:

- workspace binaries from `scripts/workspace-bins.sh --release-default`, which
  excludes the development template (`cli-template`) and targets gated by
  Cargo required features
- `completions/zsh/` and `completions/bash/`
- `README.md`, `LICENSE`, `THIRD_PARTY_LICENSES.md`, and `THIRD_PARTY_NOTICES.md`

Releases run through the private release broker: tagging, the GitHub Release,
the tap update, and fleet convergence are not done by hand from this
repository. Use the `project-release-nils-cli` skill in the broker repository
to release. The repo-owned
`scripts/ci/prepare-release-bump.sh` implements the canonical version-bump
transform the broker consumes.

`.github/workflows/prepare-private-release.yml` is a narrower preparation-only
entrypoint for the private infrastructure orchestrator. It directly calls
`scripts/ci/prepare-release-bump.sh` for canonical version preparation and a
locked workspace check on a GitHub-hosted runner, and uploads only a patch plus
a checksum-bound manifest. It has read-only repository permissions, accepts no credentials, and
does not create a branch, PR, tag, or release. The private orchestrator must
bind the artifact to the workflow run's immutable `headSha`, independently
validate the patch semantics, and own all delivery mutations.

The preparation helper bumps workspace and crate manifest versions and internal
path dependency pins, updates README release tag examples, refreshes
`Cargo.lock` with `cargo update --workspace` (preserving registry dependency
pins), and regenerates the third-party artifacts. By default it runs
`cargo check --workspace --locked`, stages only release-managed files, and
creates one local commit, `chore(release): bump cli versions to X.Y.Z`.
It never tags, pushes, publishes, or installs.

`--version X.Y.Z` is required and also accepts a leading `v`. `--full-checks`
opts into the full audit stack. `--skip-readme` omits the README update. `--allow-dirty`
permits changes only to release-managed paths. `--prepare-only` applies the
same transform and exits before validation, staging, and commit, so contract
tests can inspect the resulting release tree.

A canonical version-only release PR can take the reduced release lane only
when the exact-base detector proves the canonical transform; otherwise it
falls back to full PR CI. Release queue groups retain full validation.

When changing preparation, run the retained helper suite and release contracts:

```bash
bash scripts/ci/tests/prepare-release-bump.test.sh
bash scripts/ci/tests/prepare-private-release-workflow.test.sh
bash scripts/ci/tests/release-workflow-contract.test.sh
bash scripts/ci/tests/detect-release-only.test.sh
```

### 9.3 crates.io publishing

Local crate publish dry-runs and direct publishes use `scripts/publish-crates.sh`.
The default crate order is `release/crates-io-publish-order.txt`.

```bash
scripts/publish-crates.sh --dry-run
scripts/publish-crates.sh --publish
scripts/publish-crates.sh --crates "nils-term nils-common" --dry-run
```

GitHub workflow dispatch is available through `.github/workflows/publish-crates.yml`.
Dispatch it with `forge-cli`; in `publish` mode the workflow requires the
repository secret `CARGO_REGISTRY_TOKEN`:

```bash
forge-cli workflow dispatch publish-crates.yml --ref main \
  -f 'crates=nils-term nils-common' \
  -f mode=dry-run
```

Select the intended crate list and use `-f mode=publish` only for an authorized
publication. Follow the dispatched run in the repository's Actions interface.
After a successful publish, verify the published versions with
`scripts/crates-io-status.sh --crates "nils-term nils-common" --fail-on-missing`,
using the crate list selected for the workflow dispatch.

To query crates.io publish status locally, use:

```bash
scripts/crates-io-status.sh --all --format text
```

Detailed status-script semantics live in
`docs/runbooks/crates-io-status-script-runbook.md`.

## 10. Development log

`docs/devlog/README.md` owns the development log's conventions, entry template,
and month index. This section owns only the command contract and the validation
lane.

The `devlog` CLI maintains and queries the log:

```bash
source scripts/dev-env.sh
devlog new --title "<title>" --result "<bullet>" --why "<bullet>" \
  --evidence "<bullet>" --link "<bullet>"
devlog search <term> [--month YYYY-MM]
devlog check --base origin/main --fragments-only
```

`new` writes a unique pending fragment without touching a shared month file or
index. `scripts/ci/devlog-check.py` runs the fragment-only merge-base check in
local-fast, docs-only, full and CI change detection lanes. Local PR validation
and pull-request CI use `NILS_CLI_DEVLOG_BASE`, which defaults to a fetched
`origin/main`. For a merge group, the checker verifies that the checkout
matches the event head and uses the event's immutable `merge_group.base_sha`,
which must be an ancestor of that head. CI builds the workspace devlog binary
and exports the same writer setting.

After a successful release, the Release workflow calls the canonical fold
and opens a dedicated maintenance PR when it finds eligible fragments.
The steward can prepare a backlog fold with `scripts/ci/fold-devlog.sh`
in a managed worktree. The gate
admits only exact deterministic folding on canonical fold branches and commits
(including queue squash commits). Release preparation keeps its version-only
patch contract. Authoring, fold ownership, and correction rules
live in `docs/devlog/README.md`; CLI exits and envelopes are documented in
`crates/devlog/README.md`.

Devlog-only changes are documentation, so they validate through the docs-only
fast path in section 3.1.
