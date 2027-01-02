# Delivery and releases

Pull requests and the merge queue protect development on `main`. Code merge
groups also compile and lint affected packages on macOS, including test targets.
Every published release must separately pass full Linux and macOS validation:
a fresh run on its exact tagged commit, or verified reuse of a complete
successful release-candidate merge-group full validation at the same commit or
an identical tree. Both routes require a fresh blocking
[dependency audit](workspace-maintenance-reference.md#41-supply-chain-audit-cargo-deny)
on the tag before builds start and again before each GitHub Release publication
attempt. Ordinary PR or scoped queue checks do not authorize a release.

Before publishing to crates.io or dispatching a Homebrew update, each job
must install `cargo-deny` and pass the full audit on the tagged commit on every
attempt. A new advisory, an expired exception or an unreadable result stops
that job. The version can remain on GitHub Releases but be missing from
crates.io or Homebrew.

For a policy violation, fix the dependency or exception on `main` and cut a
new tag. If only the audit tool or its network failed, rerun just the affected
job after service recovers.

## What runs

| Lane | Work | Failure blocks |
| --- | --- | --- |
| Pull request | Linux affected-package Clippy, binary builds, tests and doctests; workspace audits; dependency policy and containment checks | Merge |
| Merge queue | Linux validation on the combined candidate. Code and test inputs require both plain (uninstrumented) macOS partitions, including Clippy in partition 1. Full validation, including instrumented macOS and the coverage floor, for release candidates. | Merge |
| Nightly / manual full CI | Full Linux tests and doctests, Linux containment, dependency policy, full instrumented macOS tests and workspace line coverage of at least 85% | Full CI; opens or updates the nightly tracker |
| Release | Authorize the invocation, then the same full Linux/macOS/coverage workflow on the exact tag SHA (skipped only when complete merge-group evidence is verified for reuse), then build and package three platform targets, publish assets, and dispatch the tap update | Release builds, assets and tap update |
| Push to `main` | Lightweight status only | No additional merge or release guarantee |

[`ci.yml`](../../.github/workflows/ci.yml) runs on PRs, merge groups and main pushes. Its full
validation caller runs daily at **05:23 UTC**, or through `workflow_dispatch`
on `main`, using [`full-validation.yml`](../../.github/workflows/full-validation.yml).
Scheduled and manual full runs share one concurrency group; newer PR pushes
cancel their superseded run, while merge-group runs remain independent.
For manual cancellation, `forge-cli run cancel <run-id> --pr <n>
--expected-head <sha>` cancels one superseded run and refuses unless it is
fenced as superseded by that pull request's current head.

The daily full run checks macOS after merge. Both test partitions run on the
scheduled `main` commit. A failed partition fails full validation and opens
or reopens the nightly tracker. The target is
the next daily run after a merge, subject to GitHub schedule and runner delays;
the schedule is not a hard deadline. Check the tracker and scheduled run when
the expected run is missing or delayed.

Budget 150 hosted macOS runner minutes per day for the scheduled partitions
(partition 1 limited to 90 minutes and partition 2 limited to 60 minutes),
excluding optional manual and release runs. The successful scheduled run
41835167531 used about 55 runner minutes across its two partitions.

The planner loads accepted policy from the immutable base, binds the source
head, combined candidate and tested tree, and records selected packages,
fallback reasons and results in `merge-validation-linux`. Unavailable planning
uses full Linux; invalid checkout/event bindings fail before validation.
Workspace manifests, CI, shared infrastructure and sensitive paths can
intentionally select FULL. Crates with no workspace dependents, generated
completion assets of a known binary, and the three audit baseline files stay
scoped; each run's job summary lists the scope, packages and reasons.

A canonical release version bump takes the reduced release-only lane (version
lockstep, third-party artifacts, publish order and a locked `cargo check`, no
test suites) without waiting for a base-commit receipt; any other dependency
change stays on the planner. The release workflow still requires full validation
of the tag, fresh or by verified reuse. Docs-only PRs run substantive
documentation audits.

Code and release merge groups run Clippy in macOS partition 1 using the same
trusted-base planner and exact candidate binding. It runs
`cargo clippy --locked --all-targets --all-features -p <package> -- -D warnings`
for affected packages and reverse dependencies, including integration test
crates. FULL, empty, or unavailable scope uses `--workspace`. It executes no
tests or coverage.

Scope and results are retained in
`merge-validation-macos-clippy`. The `test_suite` job, which the required `test`
check depends on, waits for this step through the partition verdict. PRs skip
macOS Clippy.
See the [scope consumption contract](../specs/affected-scope-ci-consumption-v1.md).

For the macOS gate, every code or test-input change selects both
workspace partitions. The classifier reads the exact merge-group diff,
including deletions and both sides of renames, with policy from the base
commit. Its exemption covers regular Markdown in designated prose paths.
Crate docs, specs, test-consumed runbooks, workflows, and shared dependencies
can all affect tests. An empty diff or unavailable classification selects the
partitions. Docs-only PRs retain their documentation audits, and prose-only
queue groups retain the Linux planner and skip macOS.

The affected-package planner is suitable for compile and lint scope. Cargo's
dependency graph cannot track every file a test reads at runtime or every
shared fixture embedded in source. The prose exemption keeps a low-cost path
without relying on a package allowlist. For ordinary code groups the shared
validation workflow runs both partitions with plain `cargo nextest` and checks
their combined result. They enforce no coverage floor and restore the
`macos-test-nextest` cache that `macos_plain_cache` saves from `main` on
nightly and manual runs. Release candidates, nightly and manual runs, and tag
validation run the instrumented partitions (`macos-test-llvm-cov`), the full
Linux jobs, and enforce the 85% macOS coverage floor in `test_macos`. A release
candidate below the floor fails full validation and blocks the release. A failed
nightly or manual run opens or updates the nightly tracker issue.

## Merge queue settings

In the active ruleset for `main`, under **Require merge queue**, set **Status
check timeout** to **240 minutes** and keep **Build concurrency** at **4** or
lower. The [gate wait](#time-limits) is sized for these values. Verify them from
the repository:

```bash
gh api repos/{owner}/{repo}/rules/branches/main \
  --jq '.[] | select(.type == "merge_queue") | .parameters
        | {check_response_timeout_minutes, max_entries_to_build}'
```

A cancellation with no runner, no steps and a confirmed acquisition error is
a capacity miss. Each macOS partition has its own chain of retry plan and retry
jobs (`_p1`, `_p2`): a partition that only missed this way is retried up to three
times, as soon as its job ends, while the other partition may still run. A failed
test in one partition fails the run but does not stop a retry of the other.
Retries do not extend the gate wait. If the retry budget or the wait expires
without a passing result, the queue can still eject the entry. Check both retry
plans and runner availability before requeueing.

The first plan of a run with Linux lanes (release candidate, nightly, manual or
tag) still waits for `test`, `test_containment`, `cargo_deny` and, when
selected, the isolation guard. A run that already failed on Linux cannot pass,
so it gets no second macOS job. `test` can run for up to 90 minutes. An ordinary
merge group skips these lanes and does not wait.

Full validation on `main` and on a stable release tag (`vMAJOR.MINOR.PATCH`)
gets one such retry. A failed test, another tag form or any other ref gets none.
GitHub still reports the run as failed after a recovered retry. The release's
`validation_gate` therefore reads the final `full_validation / gate` job of the
same run attempt and commit, and builds start only if that job succeeded.

After such a release has published, never use **Re-run failed jobs** and never
re-run the cancelled partition. Both also restart every dependent job, including
`build` and `release`, and replace the published archives and checksums. If a
later job such as `publish_crates` has a retryable failure, re-run only that job.
Automation must never rerun the entire workflow after publication, even if the
run conclusion is `failure`.

## Self-hosted macOS runner (opt-in)

Hosted macOS capacity can block a merge group or release although no test
failed, and one self-hosted seat alone is slow. The repository variable
`NILS_MACOS_RUNNER` names a second runner pool for the macOS jobs of
[`full-validation.yml`](../../.github/workflows/full-validation.yml), and both
pools work on every run. Unset, every job uses `macos-15`.

With the variable set, the first wave runs test partition 2 on that runner and
partition 1 (including queue Clippy) on hosted `macos-15`. Each retry wave moves a
missed job to the other pool, so a capacity miss on either pool still
completes: a hosted miss retries on the self-hosted runner and a missed
self-hosted job retries hosted. The exact-run and commit checks and the retry
policy stay the same. Other macOS workflows and the release build jobs always
use hosted runners.

The value is the JSON form of `runs-on`. The intended value is:

```json
["self-hosted","macOS","ARM64","nils-macos"]
```

The maintainer sets the variable and later deletes it.

### Safety rules

This repository is public, so apply every rule before registering a runner.

- The `full-validation.yml` macOS jobs run only for merge groups, scheduled or
  manually dispatched runs, and `v*` tag pushes. Never call that workflow from
  `pull_request` or `pull_request_target`.
- Those conditions do **not** protect the runner label. A pull request can edit
  workflow files and name any label. Keep the Actions setting that requires
  approval for all external contributors' fork workflows, and never approve a
  fork run before reading its workflow changes. Review workflow changes from
  other branches the same way.
- Register the runner for this repository only, as ephemeral (one job per
  registration) or just-in-time, and only while it is needed.
- Run it under a dedicated unprivileged user on a host with no provider, fleet,
  signing or personal credentials. Reset the user's files between jobs: an
  ephemeral registration alone does not clean the host.
- Never store registration tokens in the repository or in workflow files.
- A self-hosted job never saves the dependency cache, so a hosted job never
  restores files it wrote. It cannot restore what hosted runs save either:
  rust-cache stores absolute paths, and the seat's differ from the hosted
  image's. Only hosted partitions run the hosted cache action.

### Seat-local build cache (opt-in)

The runner reset rule permits one build-cache directory
([#4860](https://github.com/sympoies/nils-cli/issues/4860)). A self-hosted
macOS partition can use it in a merge group or a full validation on `main`.
Ordinary main pushes run the lightweight status job. Pull request, tag and
non-main manual runs have no seat cache.

Provision a dedicated, absolute directory outside the per-job home, Cargo
home, checkout and runner temp. Give the runner user ownership and mode
`0700`, and set `NILS_MACOS_BUILD_CACHE_ROOT` in the runner service environment
to that directory. Keep it outside the host reset's deletion roots and allow
only one active runner job to use it.

The workflow stores
`entries/<toolchain-hash>-<lockfile-hash>/{registry,git,target}` there. The key
uses `rustc -vV` and `Cargo.lock`. Only the Cargo registry and Git dependency
caches and build outputs survive. Keep the absolute checkout and Cargo home
paths stable per seat, and recreate those directories between jobs. Cargo
invalidates compiled dependencies when their source paths move. Cargo tool
installs, credentials and configuration stay in the disposable Cargo home.

The workflow checks the whole cache before and after eligible jobs. Usage
over 30 GiB of allocated disk space wipes all keys. Usage can exceed the cap
during a build. Ops schedules a weekly wipe through host provisioning. Drain
the seat and wait for its job and child processes to finish, then invoke
`python3 scripts/ci/macos-seat-cache.py wipe` from a reviewed checkout with
the same `NILS_MACOS_BUILD_CACHE_ROOT`. Use the same process immediately
if cache poisoning is suspected. The wipe removes only the `entries`
subdirectory. To disable the cache, remove the environment variable from the
runner service and restart it between jobs.

Enabled jobs log `Seat build cache: cold key <key>` when they create a key
or `Seat build cache: reusing key <key>` when they find one. A warm key confirms
that the workflow found a previous entry. Compare compile times across two
equivalent seat jobs to measure the actual reuse.

### Host prerequisites

Apple silicon macOS with the Xcode command line tools, Homebrew Bash at
`/opt/homebrew/bin/bash`, `rg` and `tmux` preinstalled, and the tool cache
directory that `actions/setup-python` requires, writable by the runner user.

The two partitions run concurrently across pools. A job waiting
for an offline self-hosted runner is not cancelled after
the hosted acquisition window, and `timeout-minutes` does not bound queue time.
Check that the runners are online before queueing. If they are not, delete the
variable, cancel the run and queue the group again. In a merge group the
[gate wait](#time-limits) ends such a wait and names the job.

## Tests-only pull requests

Use a `test/` branch and `forge-cli pr create --kind test` for additive
coverage of already-correct behavior. For example, add an assertion for a
previously untested return value in an existing dedicated test file, or add a
new test case in a dedicated test file. Include
`## Test changes` in the body and use `None.` when the detector reports no
findings. For a declaration too large for the body, commit the rows and use a
repository-relative `Declaration file: <path>` reference; see the
[test-change admission guide](../../crates/forge-cli/docs/specs/test-change-admission-v1.md).
Record the focused run and ordinary validation in `## Test plan`.

Use a `fix/` branch and `--kind bug` when replacing a flaky fixed wait with
synchronization or correcting an input fixture. Record the reproduction or
a reasoned waiver before editing and bind the evidence to the delivered head.
See the [test-first gate](../../crates/forge-cli/docs/specs/forge-cli-spec-v1.md#test_first--test-first-evidence-gate)
for the diff rules and required evidence.

## Required checks and migration

The maintainer manages the ruleset; workflow changes never edit it automatically.
After migration, both PRs and merge groups require these exact check names:

- `test`
- `test_containment`
- `cargo-deny (advisories + bans)`
- `agent-session tempdir probe`, from its own workflow; it runs on PR heads and
  reports a skipped check for merge groups

`test` is a short job that runs no tests itself. It passes only when both
`changes` and `test_suite` succeeded, so a failed, cancelled or skipped Linux
suite fails the required check. `test_suite` runs the Linux checks and, in a
merge group, waits for the final full-validation gate.

The previous required names are `test`, `test_macos`, and `coverage`.
`test_macos` and `coverage` run in the full validation profile. The required
`test` check enforces the Clippy result through `test_suite` and
partition 1. Verify that code queue groups report successful macOS Clippy and
both macOS partitions. If either partition fails, the shared validation workflow
fails, `test_suite` fails and the required `test` check rejects the group. A
cancelled, skipped, or missing required validation result also fails `test`. GitHub
requires `test` to pass on the merge-group SHA before landing it. The following
order documents the earlier full-validation migration:

Apply this order at the migration merge:

1. Review the workflow change and its hosted Linux results. Pause new queue
   admissions and drain any old groups before changing required contexts.
2. Add `test_containment` and `cargo-deny (advisories + bans)` to the ruleset
   while retaining `test`, `test_macos`, and `coverage`. Both added jobs already
   exist in the old workflow. Confirm their current PR results are successful.
3. Remove `test_macos` and `coverage` from required contexts immediately before
   admitting the migration PR. Keep all three Linux contexts required.
4. Enqueue the reviewed migration PR; require all three Linux checks on its
   actual group commit. Inspect the retained selected scope or full fallback.
5. Verify the merged workflow and start a full manual CI run on `main`, then
   resume queue admissions. Retain its result and the first nightly result.

This avoids a missing required macOS/coverage context blocking the migration
and preserves Linux containment and dependency failures as merge blockers.
For rollback, restore the prior workflow under the Linux ruleset, prove its
macOS/coverage jobs report again, then restore the previous required contexts.
Do not require removed checks before their producers are restored.

## Waiting for CI

Authors and stewards wait for a PR's checks with a single
`forge-cli pr wait-checks <PR>` call, not with a loop around `pr checks` or
`gh pr checks`. One shared account serves every waiting session, so each
repeated read counts against the same provider rate limit.

- `pr wait-checks` reads the head's checks cheaply between verdicts, with one
  GraphQL query per poll for the head metadata, check runs and statuses, and
  confirms every success or failure with one complete read. A required check
  that is still missing makes the poll re-read the required set (two more
  calls), so a changed configuration is picked up while the wait is pending.
- `--interval` is the first pause. While the checks stay unchanged the pause
  grows by half per poll up to two minutes; any change in the checks resets it.
- Set `--timeout` to the longest wait you can accept and rerun the same command
  on `checks_timeout`; use `pr checks` only for a one-off look.

## Waiting in the merge queue

`forge-cli pr merge` on a queued base enqueues once, then only reads.

- Each poll is one GraphQL query, authorized and audited as `api_read`;
  mutations stay `api_write`.
- The first pause is 15 s. It grows by half per poll while the queue entry is
  unchanged, up to 120 s, and any change resets it.
- `backend_rate_limited` is transient. The wait honours `Retry-After` and
  `X-RateLimit-Reset`, else doubles the pause up to five minutes, never past
  `--queue-timeout`.
- The exit grace polls every 5 s for at most 60 s.
- A typical 30-minute wait on an unchanged entry makes 20 queue reads, plus
  the policy read and the one enqueue. A verified identity is reused for 10
  minutes, so the wait adds about one identity verification per 10 minutes.

## Removing one queued pull request

Use `forge-cli pr dequeue` when a known-bad head has a repair ready, a
queued head conflicts with the base, or an approved change needs to give
up its place for release work. Confirm the PR head, not the merge-group
commit. For example, preview a repair before removing the entry.

```bash
forge-cli pr dequeue 42 --expected-head "$HEAD_SHA" --reason "Repair ready for failing check" --dry-run
forge-cli pr dequeue 42 --expected-head "$HEAD_SHA" --reason "Repair ready for failing check" --format json
```

Keep the receipt. Only `outcome=dequeued` confirms that GitHub returned
the selected entry and a fresh read found the same open head out of the
queue. GitHub takes only a PR ID as the target. A replacement queued
between the last head check and removal can be removed instead. Inspect
the observed head on `dequeue_head_changed`. Never blindly repeat an
uncertain attempt or assume a missing entry proves who removed it.

[Auto-merge can add an eligible PR to the queue](https://docs.github.com/en/pull-requests/how-tos/merge-and-close-pull-requests/merging-a-pull-request-with-a-merge-queue).
If it remains active or the PR reappears, check its settings and queue
state before proceeding. The command leaves auto-merge alone.

Dequeue leaves the PR open with labels, reviews and approval intact. An
unchanged approved head can return through `pr merge` without a new review
solely because it yielded. Dequeue replaces neither review nor required
checks. Follow normal review and check rules for a repaired head.
See the [outcome guide](../../crates/forge-cli/docs/specs/forge-merge-v1.md#pr-dequeue).

## Release flow

Before version preparation, write and review `docs/releases/vX.Y.Z.md` in an
ordinary PR. Use merged PR bodies and devlog fragments to cover these sections:
`## Upgrade notes`, `## New features`, `## Behavior changes`, `## Fixes`, and
`## Limitations`. Write `None.` under Upgrade notes when no action is required.
Preparation and publication reject a missing file or an empty or missing Upgrade
notes section. The release publishes the curated file followed by the generated
changelog. A release that bumps a lineage, protocol or wire-schema version
completes the [Schema/protocol bump gate](#schemaprotocol-bump-gate) first;
the gate's plans are written in that release's `## Upgrade notes`.

### Schema/protocol bump gate

Recognize a bump by a new or changed `schema_version` value in stored session
records, create bodies or remote service messages. The `agent-session` readers
reject unknown fields, so even an added field is a cross-version break and
needs this gate. The lineage v2 rollout in v1.47.11 is the reference incident
(#4999, #4996). Before the release is cut, record all three items:

1. **Migration plan.** What converts, the conversion command, the order across
   daemons, live managed sessions and their per-session sidecars, the rollback
   path, and how the operator tells it is done on every host. Worked example:
   the lineage v2
   [Rollout order](../../crates/agent-session/docs/specs/session-lineage-work-v2.md#rollout-order).
2. **Cross-version plan.** Choose one: adjacent-version wire compatibility for
   a stated window, following the bounded rollback window rule in
   [DEVELOPMENT.md](../../DEVELOPMENT.md); or an explicit fleet cut-over where
   every managed host upgrades in one window and no cross-host dispatch runs
   until all hosts are done.
3. **Live-session guard.** Conversion must not silently stop or strand live
   managed sessions: it refuses while one would be affected, or it documents
   the supported continuity path. Example: the `lineage-migrate-live-sessions`
   refusal in the [v1.47.12 Upgrade
   notes](../releases/v1.47.12.md#upgrade-notes).

Before opening a version-bump PR, the release owner must:

1. Record the current `main` commit as the intended release base.
2. Confirm a successful scheduled full CI run on that exact commit, or dispatch
   the `CI` workflow on `main` and wait for full validation to pass. Check that
   both macOS partitions and the full-validation gate succeeded for that commit.
3. Recheck `main` before opening the PR. If it advanced, repeat the validation
   for the new base. Investigate a failed run before preparing the release.
4. Check whether the release bumps a lineage, protocol or wire-schema version.
   If it does, complete the [schema/protocol bump
   gate](#schemaprotocol-bump-gate) before opening the PR.

The additional full run costs about 55 hosted macOS runner minutes per release
based on scheduled run 41835167531, with a 150-minute maximum from the two job
timeouts (90 minutes for partition 1 and 60 minutes for partition 2). A matching
green nightly avoids that additional run. This is an owner
checklist: the release broker opens the PR outside this repository, so the
preparation workflow cannot enforce the check at PR creation. The release queue
still validates its combined candidate independently.

Version preparation makes a reviewed version-bump PR. The authorized release
broker owns stable `vMAJOR.MINOR.PATCH` tags and release publication; maintainers
must not tag or publish from an ordinary delivery session.
[`release.yml`](../../.github/workflows/release.yml) also supports authorized recovery dispatch
on an existing stable tag. A trusted broker identity must start every rerun,
including **Re-run failed jobs**. GitHub Release, crates.io publication, the
release devlog fold and tap dispatch each check the current attempt even
when GitHub reuses the original authorization job.

After validation, **Build (aarch64-apple-darwin)** has **three attempts total**
on hosted `macos-15`. All attempts and planning share **50 minutes** to acquire
a runner, starting at the end of `validation_gate`. GitHub must record an assigned
runner with `started_at` before the deadline. Its build can finish afterward.
An independent Linux job checks acquisition during the wait. GitHub may still
show a queued job after the deadline. A late runner can execute the queued
job, but its result cannot authorize a release. The watcher has read access
only, so it cannot cancel queued work.

Only a cancelled Mac job with no assigned runner, no steps and the exact hosted
acquisition failure annotation can trigger the next attempt. Manual cancellation,
build or upload failure and unverifiable evidence stop recovery. Each report
shows the attempt, queue time, result, reason and decision. Read the job summaries
and `macos_gate` even if an earlier cancellation left the run red.

Retries use the same tag and commit. Both Linux targets build once. Publication
requires both Linux archives and one successful Mac build. If the budget runs
out, check the release and its assets before requesting authorized recovery on
the existing tag. After publication, follow the [rerun precautions](#merge-queue-settings)
for the cancelled Mac build as well as validation partitions.

The release runs full validation itself, unless it verifies complete reusable
evidence from a release-candidate merge group (the `verify_ci` job in
[workspace-ci-entrypoint-inventory-v1](../specs/workspace-ci-entrypoint-inventory-v1.md)).
The evidence is a completed merge-group run in which every full-validation job,
including `gate`, succeeded with its marker, and every other job succeeded or
was skipped. The one exception is a macOS partition attempt that no runner took
and whose later retry passed. GitHub concludes such a run as a failure, so the
jobs decide and the run conclusion does not.

Every validation and build checkout
pins the caller's immutable `github.sha`; the expected commit input is checked
at the final gate and cannot select a different checkout. Its final gate rejects failed, cancelled,
skipped or missing Linux, macOS, coverage, containment or dependency jobs.
Only then can release builds start. Coverage uses the full-workspace 85% floor,
with an LCOV report required; source-PR checks and ordinary merge-group checks
cannot substitute for this gate. Releases build native Linux x86_64/aarch64 and macOS aarch64
archives, audit third-party notices, upload assets, publish the GitHub Release,
and wait up to 30 minutes for the matching tap update run. A failed or pending
tap run emits a warning with its link; release publication does not wait on
runner capacity indefinitely.

The release workflow run can remain active for up to approximately 33 minutes
after dispatch while it finds and checks the tap run.

After the GitHub Release,
a hosted job publishes workspace crates in the audited order when the latest
crates.io publication is at least seven days old. Set the repository variable
`CRATES_IO_PUBLISH_INTERVAL_DAYS` to change the interval. A partial publication
can be retried because existing versions are skipped. The job summary reports
skips and failures without failing the release. For a retryable registry error,
rerun only **Publish crates.io packages** after recovery. The registry token
must be authorized to publish existing crates and create crates that are not
yet on crates.io.
For an out-of-cycle publication, use the manual [`publish-crates.yml`](../../.github/workflows/publish-crates.yml) flow.
In `publish` mode, the selected ref must pass a fresh full cargo-deny audit
before any crate is published, while dry runs skip the audit.

After a release, upgrade hosts that run reviewers to the new forge-cli version
before starting new reviews.

### Devlog fold review admission and recovery

A fold stays valid when other PRs add fragments to `main` before it merges:
the merge-group gate replays only the fragments the fold retired and accepts a
generated pending index that omits entries of retained fragments. The
candidate carries no preparation base, so the gate cannot limit omissions to
fragments that landed later. Every other README byte, the month files and all
fragment files must still match the deterministic fold, so a stale fold needs
no regeneration or second queue slot.

Designated review is required for ordinary PRs and manual backlog folds.
Automatic admission applies only to the canonical devlog fold generated by
the [Release workflow](../../.github/workflows/release.yml) after a successful
stable publication. The workflow uses code from protected `main`, the
release record and tag from GitHub, and an immutable preparation artifact from
the original trusted run for that publication. The verified release ID scopes
the branch, PR history and preparation lookup. The publication's UTC date
remains the exclusive fold cutoff.

For a tag target already in protected main history, that commit is the fold's
main anchor. A governed release can tag the signed head of a release PR after
its protected squash. The fold checks the verified annotated tag and signed
release head, then finds the exact associated merged release PR and verifies
the signature of its squash in protected main history. The signed bump's
parent must be an ancestor of or equal to the recorded PR base, which must be
an ancestor of or equal to the squash's sole parent. The fold uses Git's
three-way merge to replay the signed bump onto that parent. The replay must
apply cleanly, change the parent and produce the same complete tree as the
squash, including every path, object ID and mode. This preserves independent
edits from earlier queue entries, even in a release-bumped file. The verified
squash stays the anchor after the release branch is deleted.

The artifact binds the release, main anchor, branch, exact base, signed App
head, full tree and captured paths. Replay requires the anchor in the recorded
base's history. Admission verifies App authorship and GitHub's verified
signature and independently reruns the fold from that base. The full tree must
match, including the generated devlog index.

If `main` advances before enqueue, the workflow fetches the latest protected
tip and requires it to descend from the verified fold base. It regenerates
with the same UTC cutoff, verifies the complete replacement tree and signature,
and waits for CI on the replacement head and base. For an existing open,
never-queued App PR, it uses GitHub's [exact-ref update](https://docs.github.com/en/graphql/reference/git#updaterefs)
to replace only the previously verified head on the canonical fold branch.
Holds, freezes and queue state still apply. If no eligible fragments remain,
the workflow skips the fold and closes any verified never-queued App PR for
it. The preparation artifact is never overwritten. Reruns independently
replay and verify any replacement already published to the canonical branch.

The Actions read client verifies the squash queue and required-check policy
through GitHub's effective branch rules endpoint. That endpoint requires
[Metadata read](https://docs.github.com/en/rest/repos/rules#get-rules-for-a-branch).
The same client reads the exact PR CI results, base and head, repository
freeze, PR hold labels, and PR queue state and history. The App submits
the verified head to GitHub's existing protected squash queue. GitHub runs the
usual merge-group checks and decides whether to merge. The workflow reads back the merged SHA and confirms that every captured
fragment is absent from both that SHA and current `main`.

Use the **Fold release devlog / Fold publication and admission** job in the
Release run to locate a stuck fold. The job summary and
`devlog-fold-result-<attempt>` artifact record the last stage, run and PR
links, and any available CI, queue and merge evidence. A failure, cancellation
or missing fold job after publication is routed through the governed alert
path to the delivery steward and repository lead. Required PR CI has a
30-minute wait and the queue read-back has a 95-minute wait. Check the provider
PR and queue before retrying. If a hold is placed on a PR already in the queue,
the steward removes it from the queue.

Rerun the original Release run's failed job after resolving a transient
provider error or if repeated advances exhaust the 30-minute admission window.
The job uses the original preparation to verify or regenerate the fold. If
the head cannot be verified, the release branch conflicts, the queue removed
the entry, or the receipt is unavailable, the steward reconciles the exact PR
through designated review.

For an authorization failure, record the run, PR, client role, and denied
operation. An Actions read failure in `FoldAdmission` reports `FORBIDDEN`
with a sanitized GraphQL field path when GitHub supplies one. If the path
is unavailable, have the owner authorize an isolated read-only Actions
probe with the same permission profile.

Use the exact PR for a baseline
read of identity, base, head, and holds. Then select `isInMergeQueue`,
`mergeQueueEntry`, and each queue timeline alias individually. For failures
from a query that selects `repository.mergeQueue`, probe its configuration
separately and compare it with the effective REST branch rules. GitHub
documents a separate App permission for
[merge queues](https://docs.github.com/en/rest/apps/apps#create-an-installation-access-token-for-an-app),
but the field path is needed to identify the denied selection.

Retain only the operation, result, and sanitized error type and field path.
Keep credentials and raw responses out of logs. The probe uses no enqueue
client, writes no provider state, and leaves the original preparation intact.
For a denied App operation, the owner inspects the App installation grant
for that operation. Record the first authorized production release's
automatic queue and merge receipts
on [#3879](https://github.com/sympoies/nils-cli/issues/3879).

## Claude Code release check

[`claude-release-check.yml`](../../.github/workflows/claude-release-check.yml)
runs hourly on `main`. A `plan` job with read-only repository, issue and
pull-request permissions runs first. When the newest stable version is above
the reviewed range and a candidate PR (any state, head `ci/claude-range-<version>`)
or a failure issue (any state) already exists for it, the scheduled run skips the
`check` and `publish` jobs: no Rust setup, cargo build, isolated install or
provider write, and the run stays green. A new version, an in-range version, a
failed lookup and every manual dispatch run the full check.

Cost while a candidate waits for native acceptance, per day: before, up to 24
full runs (Rust toolchain, `cargo test --no-run -p nils-agent-session` and the
isolated install; a run that reached those steps took about 4 minutes); after,
up to 24 plan-only runs of roughly half a minute each, plus one full run per new
version.

A candidate failure is reported once: the first failing run fails red and opens
the version-keyed issue, which keeps its first evidence. Later scheduled runs
skip, so they no longer fail every hour. To retry after a fix, dispatch the
workflow manually; it does not skip.

### Orphan candidate branch

If PR creation fails after `ci/claude-range-<version>`
was pushed, a rerun on the unchanged `main` commit recovers it. After `main`
moves, the run stops with `candidate branch occupied; maintainer reconciliation
required` and does not recover automatically. Reconcile as a maintainer:

1. Confirm there is no PR for the branch, open or closed. Inspect its commits
   and changes against its base: every commit must be workflow-generated, and
   only the generated range files may change. If either check fails, stop and
   investigate; do not delete the branch.
2. Record the exact branch head on the tracking issue.
3. The maintainer, or a session authorized by the maintainer for this branch,
   deletes exactly that branch using its recorded head as the lease. Never use
   a wildcard; run one command per branch:

   ```bash
   git push --force-with-lease=refs/heads/ci/claude-range-<version>:<recorded-head-sha> origin --delete ci/claude-range-<version>
   ```

4. Dispatch the workflow manually on `main`; it opens the draft candidate from
   the current `main`.

## Failure recovery

For a PR or queue failure, inspect the earliest failing step and its plan,
validation receipt and JUnit artifacts. Repair through the PR, validate the
new head, and requeue after review. A full fallback is valid evidence of full
Linux execution, not evidence that scope planning succeeded.

A failed full nightly run, including one with a cancelled job, opens or updates
one bot-owned tracking issue. Cancelling the whole run skips the report. The
issue includes the failed commit, run URL, and comparison from the last
earlier successful scheduled nightly. With no green baseline, it says so.
Updates preserve maintainer notes outside the generated section. Repeated
failures reuse the issue; a later successful scheduled or manual full run
closes it, and a new failure reopens it. Duplicate markers, API failures or
invalid ownership fail the reporting job visibly rather than creating another
issue. Reporting runs with issue-write permission only on trusted `main`.

Inspect the first failure and bisect the recorded range. Repair or revert the
culprit through a reviewed PR and run full CI on `main` again. A missed scope
also needs a regression in the selector. Nightly failure does not automatically
change rulesets, revert code, or waive the release gate.

If a release gate fails, no release assets or tap dispatch can occur. Retain
its logs and artifacts, fix the defect through a PR, and let the broker prepare
a new release commit/tag. For infrastructure-only failures, the authorized
broker may rerun the existing tag; full validation must succeed before builds.
If publication or tap dispatch fails after successful builds, inspect the
existing release/run first and use the broker's recovery flow to avoid
publishing a conflicting release. Never bypass a failed validation gate.

For a failed tap update, open the tap run linked in the **Dispatch Homebrew tap update** job warning, inspect the named
failed or cancelled job, and check the current tap formula version. Re-run
failed jobs only if a newer release has not already updated the formula; an
older run can overwrite a newer version. After resolving the problem, use
**Re-run failed jobs** and confirm the formula version after the rerun.

## Time limits

| Job | Limit |
| --- | --- |
| Change detection | 60 minutes |
| Linux CI validation (`test_suite` in `ci.yml`) | 220 minutes |
| Required `test` check (`ci.yml`) | 5 minutes |
| Linux full validation (`full-validation.yml`) | 90 minutes |
| Linux containment | 25 minutes |
| Dependency policy | 15 minutes |
| Full macOS test partition (two run in parallel) | 90 minutes for partition 1 (which also runs Clippy in a merge group); 60 minutes for partition 2 |
| Full macOS coverage merge and floor | 15 minutes |
| Coverage report / nightly issue update | 10 minutes each |
| Final full-validation gate | 5 minutes |
| Release invocation authorization | 35 minutes |

A merge-group entry runs the `test_suite` job beside the Linux and the two
macOS partition jobs. Its last step waits for the final full-validation gate, so
a recovered hosted macOS runner retry adds no Linux time. The wait fails closed
unless the gate succeeded for the exact run attempt and commit.

Three limits must stay in this order:

| Limit | Minutes | Where |
| --- | ---: | --- |
| Gate wait, from the `test_suite` job start | 210 | `ci.yml`, `deadlineMs` |
| `test_suite` job timeout | 220 | `ci.yml` |
| Merge queue status check timeout | 240 | [ruleset setting](#merge-queue-settings) |

A queued or running macOS job does not fail the group before the wait ends.
With no hosted runner, one group needs about 33 minutes on the single
self-hosted runner, so four groups need about 132 minutes of its time, after
about 15 minutes of hosted acquisition. The rest is margin for a release
candidate's instrumented partitions. When the wait does run out, the error
names the jobs that are still waiting or running and says that no test failed.
A full-validation job that failed ends the wait at once, because no retry covers
it. A failure in the runner set-up step alone and a capacity cancellation keep
the wait open for the retry plan.

Before that change, a release queue entry ran the Linux and the two macOS
partition jobs in parallel before the required `test` job. In the [v1.40.8 version PR merge-group
run](https://github.com/sympoies/nils-cli/actions/runs/41797597406), the entry
took 31.4 minutes end to end. The Linux full-validation `test` job was the
critical path at 28.5 minutes; the macOS partitions took 26.1 and 17.7 minutes,
and the required `test` job added about 2 minutes. Before the split, the single
macOS job took about 60 minutes and set the entry's length.

The Linux full-validation ceiling is 90 minutes. Recent runs passed in 62m38s
in a [daily run](https://github.com/sympoies/nils-cli/actions/runs/53297249719)
and 62m13s in a [release-candidate queue run](https://github.com/sympoies/nils-cli/actions/runs/53308681354),
while [daily run 53147426684](https://github.com/sympoies/nils-cli/actions/runs/53147426684)
and [release-candidate queue run 53316717236](https://github.com/sympoies/nils-cli/actions/runs/53316717236)
(13,022 of 14,385 tests passed, 0 failed) hit the previous 66-minute limit.
At that pace the job would have needed about 71 minutes, so 90 minutes covers
the estimated runtime with room to spare. The release PR's 60-minute check wait
does not cover this job, because it never runs on a pull request. The ceiling
stays below the 210-minute gate wait.

The nextest CI profile terminates an individual test after its configured
10-minute slow-test bound; job limits also catch hung builds or tool installs.
Build, packaging and publication jobs retain GitHub Actions' default job limit.
Timeouts and cancellations cannot satisfy the full-validation gate.

For local commands and prerequisites, see [DEVELOPMENT.md](../../DEVELOPMENT.md)
and the [workspace maintenance reference](workspace-maintenance-reference.md).

### Run the agent-session tempdir probe at an unchanged PR head

To retrigger the pull-request workflows without pushing a new commit, close and
reopen the pull request with `forge-cli pr close <number>` followed by
`forge-cli pr reopen <number> --expected-head <sha>`, using the full SHA read
from the PR. The command checks the head before and after the mutation; provider
operations are not atomic with those reads. The agent-session tempdir probe runs
at the PR head when its input paths qualify.
