# Workspace CI Entrypoint Inventory v1

## Purpose

This inventory records the canonical owner for each active CI/release workflow
check, the default local validation path, and keep/delete criteria for helper
scripts.
It is the source of truth for Sprint 1 CI entrypoint consolidation.

## Keep/Delete Criteria

A helper path is `keep` only when at least one active caller is discoverable by repository search in one of:

- GitHub workflow YAML (`.github/workflows/*.yml`)
- Canonical contributor docs (`README.md`, `DEVELOPMENT.md`, `docs/runbooks/**`, crate READMEs)
- Canonical runtime entrypoints (`scripts/**`, `.agents/**`, `wrappers/**`) used by active workflows/docs

A helper path is `delete-candidate` when no active caller exists outside historical/transient
planning artifacts. Removal of a `delete-candidate` script is a separate code-change task and is
out of scope for this governance inventory; flag it as a follow-up.

## Canonical Workflow Owners

### `.github/workflows/ci.yml`

| Job | Step | Canonical owner | Decision | Notes |
| --- | --- | --- | --- | --- |
| (workflow) | `concurrency` | workflow-local expression | keep | Groups `pull_request` runs by PR number and cancels a superseded run; `merge_group` runs get a unique `run_id` group. Main pushes use the `main-push` group and run only the lightweight `main_push` status job. Scheduled nightly and manual runs execute the full validation on main, serialized as `nightly-main`. |
| `changes` | `Detect change set` | `scripts/ci/detect-docs-only.sh` plus exact-base `scripts/ci/detect-release-only.sh` policy | keep | Emits `base_sha`, `docs_only`, `head_sha`, `release_branch`, and `release_candidate`. Release policy is loaded from the exact base SHA; missing or invalid policy emits `release_candidate=false`. |
| `changes` | `Finalize fail-closed CI lane` | workflow-local boolean | keep | Emits `release_only=true` only when the exact-base detector proved a canonical release bump (`release_candidate=true`); every other state emits false. No full base-CI receipt is required. Release PRs keep the reduced preparation lane; release-candidate merge groups run shared full validation on the combined candidate, and `test_suite` waits for its success. Ordinary scoped PR/queue checks alone supply no reusable full-validation evidence. |
| `test_suite` | Linux affected checks | `scripts/ci/nils-cli-checks-entrypoint.sh --ci-merge-plan` | keep | PR and combined merge-group candidate; accepted-base plan, strict binding and full Linux fallback. Docs/release PR shortcuts retain their proven audits. |
| `test` | required Linux verdict | workflow-local result check | keep | 5 minutes, no tests. Runs with `always()` and passes only when `changes` and `test_suite` both succeeded, so a failed, cancelled or skipped need fails the required check rather than becoming an accepted skip. |
| `test_containment` | Linux cgroup canary | workflow-local test command and systemd setup | keep | Required alongside `test`; steps skip on docs-only/proven release-only PRs. |
| `cargo_deny` | dependency policy | `scripts/ci/cargo-deny-audit.sh` | keep | Required name is `cargo-deny (advisories + bans)`. Only a verified dependency-neutral diff permits advisory warnings. |
| `full_validation` | exact-candidate merge queue and full nightly/manual validation | `.github/workflows/full-validation.yml` | keep | Runs on every merge group and nightly or on dispatch on main. Release groups and nightly/manual runs use the full suite. Ordinary code groups require the plain macOS partitions and Clippy, and exact-base prose-only groups skip macOS. In a merge group, `test_suite` polls the final `gate` job until its wait budget ends. It accepts only one completed, successful gate from the same run ID, run attempt and commit. |
| `nightly_report` | failure tracking and recovery | `.github/scripts/nightly-tracker.cjs` | keep | Serialized bot-owned issue, failed SHA and last green scheduled range; closes on full recovery, reopens on later failure. Records success only when the final `gate` job passes the same run, attempt and commit check; otherwise it records a failure. Skipped when the whole run is cancelled. |
| `main_push` | lightweight main status | workflow-local summary | keep | Main pushes do not repeat the test matrix. |
| `coverage_badge` | badge generation/publish | `scripts/ci/coverage-badge.sh` | keep | Successful nightly/manual full validation supplies LCOV. Without a final `gate` job that passes the same run, attempt and commit check, the badge steps are skipped. |

### `.github/workflows/full-validation.yml`

| Job | Step | Canonical owner | Decision | Notes |
| --- | --- | --- | --- | --- |
| `test` | full Linux checks/doctests | canonical full checks entrypoint | keep | 90 minutes, nextest; caller event SHA, full audit stack. |
| `test_containment` | Linux cgroup canary | workflow-local test command and systemd setup | keep | 25 minutes, required by final full gate. |
| `isolation_guard` | poisoned-environment test isolation | workflow-local guard command | keep | 40 minutes; runs on nightly and manual validation, not release-candidate validation. |
| `cargo_deny` | dependency policy | `scripts/ci/cargo-deny-audit.sh` | keep | 15 minutes, required by final full gate. |
| `test_macos_partition_p1`, `test_macos_partition_p2` | workspace tests, 2 nextest partitions; plain in ordinary merge groups (`macos-test-nextest` namespace), instrumented otherwise (`macos-test-llvm-cov` namespace) | full checks entrypoint, `NILS_CLI_NEXTEST_PARTITION` | keep | 90 minutes for partition 1 on every event; 60 minutes for partition 2. In merge groups, partition 1 also runs `scripts/ci/nils-cli-macos-clippy.py` and uploads `merge-validation-macos-clippy`. Uploads partition LCOV (instrumented runs only) and JUnit. |
| `macos_plain_cache` | saves the `macos-test-nextest` rust-cache namespace from `main` | `cargo nextest --no-run`, `cargo clippy` | keep | Hosted `macos-15`, nightly and manual runs on `main` only. 60 minutes. Not part of the gate. |
| `macos_retry_plan_p1`, `test_macos_partition_retry_p1` (and `_p2`; plus `…2` and `…3` waves, merge group only), `macos_check` | transient-failure retry and strict macOS verdict | `.github/scripts/macos-runner-capacity.cjs` | keep | One retry wave on `main` and stable release tags (three in a merge group, with a 2-minute backoff before waves 2 and 3) for proven transient-only failures on the same commit, planned per partition without waiting for the other one: unacquired capacity misses, and set-up failures whose only failed step is the runner set-up step (`Set up job`, or `Set up runner` on a self-hosted seat), no user step ran, and whose failure annotations full-match an allowlisted set-up error: a provider manifest error, or a self-hosted admission-floor refusal (exit 78). Coverage and the final gate depend on the successful verdict. |
| `test_macos` | merge partition LCOV, enforce floor | `scripts/ci/merge-lcov.py` | keep | 15 minutes, ubuntu; 85% workspace floor on merged line data. LCOV artifact retained; HTML report only for nightly and manual runs. |
| `coverage` | LCOV and summary | `scripts/ci/coverage-summary.sh` | keep | 10 minutes, requires nonempty merged macOS report. |
| `gate` | exact-commit all-lane guard | `.github/scripts/full-validation-gate.cjs` | keep | 5 minutes. Runs with `!cancelled()`, so only a cancelled run skips it, and requires success from every required lane. Ordinary merge groups require only `macos_check`; release merge groups and nightly, manual and release-tag runs require every other lane too. It requires `isolation_guard` only when enabled; a skipped, cancelled, or missing required lane fails. |

### `.github/workflows/release.yml`

| Job | Step | Canonical owner | Decision | Notes |
| --- | --- | --- | --- | --- |
| `verify_ci` | authorize release invocation and find reusable full validation | `.github/scripts/validate-release-invocation.sh` + `.github/scripts/release-validation-reuse.cjs` | keep | Authorizes the stable tag and trusted invocation/rerun first, then looks for successful same-repository `ci.yml` merge-group evidence at the exact release commit or a commit whose tree is verified identical through the commit API. Reuse requires exactly one completed successful `full_validation /` job for each of `test`, `test_macos`, `coverage`, `test_containment`, `cargo-deny (advisories + bans)`, `macos_check`, and `gate`, plus successful full-validation markers in `test`, `test_macos`, and `coverage`; PR leaf checks or names alone are insufficient. |
| `full_validation` | fallback full tagged-commit tests | `.github/workflows/full-validation.yml` | keep | After authorization, runs on the immutable tag SHA unless complete reusable evidence was verified. Missing, failed, incomplete, unverifiable, or unavailable evidence falls back to full tag validation. |
| `validation_gate` | require authorized full validation | `.github/scripts/release-validation-reuse.cjs` `requireReleaseValidation` | keep | Runs with `always()` and requires successful authorization plus either verified reuse with the fallback skipped, or a successful full tag fallback. When a recovered macOS retry leaves the fallback result non-success, it reads the final `full_validation / gate` job of the exact run attempt and commit (`actions: read`). A fresh `scripts/ci/cargo-deny-audit.sh` check blocks on advisories and bans even after reuse. Builds depend on this gate. |
| `build` | ripgrep bootstrap | inline OS bootstrap shell | keep | Platform package manager differences remain workflow-local. |
| `build` | `Regenerate third-party artifacts` | `scripts/generate-third-party-artifacts.sh` | keep | Canonical artifact generation gate. |
| `build_macos` and retries | shared `build` steps | hosted macOS matrix | keep | Same commit, toolchain, packaging and artifact name on each attempt. |
| `macos_report`, `macos_report2`, `macos_report3`, `macos_wait`, `macos_gate` | classify attempts, enforce acquisition deadline and require one successful build | `.github/scripts/release-macos-retry.cjs` + workflow verdict | keep | Three attempts share 50 minutes. Only confirmed hosted acquisition misses admit retries. |
| `build` | `Package` | `scripts/workspace-bins.sh` + inline packaging shell | keep | Packaging owns workspace binary discovery through script entrypoint. |
| `build` | `Audit release tarball third-party artifacts` | `scripts/ci/release-tarball-third-party-audit.sh` | keep | Canonical release artifact audit. |
| `release` | `Validate release notes` | `scripts/ci/validate-release-notes.sh` | keep | Requires `docs/releases/v<version>.md` with a nonempty `## Upgrade notes` section before publication. |
| `release` | publish GitHub release | `softprops/action-gh-release@v3` | keep | Standard release publication action. |
| `fold_release_devlog` | fold and admit the release devlog | `.github/workflows/devlog-fold.yml` | keep | After a successful release and if not cancelled, invokes the reusable workflow with the published release ID. |
| `publish_crates` | publish crates.io packages when the interval allows | `scripts/release-crates-publish.py` | keep | After a successful release and if not cancelled; `continue-on-error`. `CRATES_IO_PUBLISH_INTERVAL_DAYS` sets the interval (default 7). |
| `dispatch_homebrew_tap` | `Dispatch formula update` | workflow-local script | keep | After a successful release and if not cancelled, dispatches the `sympoies/homebrew-tap` formula update and finds the matching run. See [delivery and releases](../runbooks/delivery-and-releases.md). |
| `build` | `Cache cargo` | `Swatinem/rust-cache` restore-only (`save-if: false`) | keep | Restores `shared-key: release-<target>`, which `.github/workflows/release-cache.yml` saves on `main`. A tag run can restore default-branch caches, but not caches saved on another tag. |

### `.github/workflows/release-cache.yml`

| Job | Step | Canonical owner | Decision | Notes |
| --- | --- | --- | --- | --- |
| `warm` | `Cache cargo`, `Build (release)` | `Swatinem/rust-cache` + the release build command | keep | Runs daily, on dispatch, and when the workflow itself changes on `main`. For each `release.yml` target it runs `cargo build --release --workspace --locked --target <target>`, saving the dependency cache under `release-<target>`. On an exact cache hit it skips the build. It does not trigger on `Cargo.lock`, because every release bump rewrites it, and warming then would start two macOS jobs beside the release. The restore key omits the lockfile hash, so the cache stays mostly warm across dependency bumps. |

### `.github/workflows/rustsec.yml`

| Job | Step | Owner | Status | Notes |
| --- | --- | --- | --- | --- |
| `audit` | Audit main and open new advisory issues | `scripts/ci/cargo-deny-audit.sh` + `.github/scripts/rustsec.cjs` | keep | Every six hours, report new advisories once and surface monitoring failures. |

### `.github/workflows/peekaboo-release-check.yml`

| Job | Step | Canonical owner | Decision | Notes |
| --- | --- | --- | --- | --- |
| `check` | `Check stable official releases` | `.github/scripts/peekaboo-release-check.cjs` | keep | Daily/manual, serialized default-branch discovery. Summary and JSON retain last-checked/current/newest/candidate status. Upserts one candidate issue per tag across all issue states without changing the accepted lock. |
| `check` | `Test release discovery fixtures` | `scripts/ci/tests/peekaboo-release-check.test.cjs` | keep | Also run by the full required-checks entrypoint; tests stable filtering, repeat/closed candidates, failures and workflow routing without network/provider writes. |

### `.github/workflows/publish-crates.yml`

| Job | Step | Canonical owner | Decision | Notes |
| --- | --- | --- | --- | --- |
| `publish` | `Publish selected crates` | `scripts/publish-crates.sh` | keep | Canonical crates publish/dry-run entrypoint. |

## Required-Checks Script Ownership

`./scripts/ci/nils-cli-verification.sh` is canonical for full CI verification ordering:

1. docs/stale/third-party/completion audits (`scripts/ci/*`)
2. completion registration/parity checks
3. compile/test gates (`cargo fmt`, `cargo clippy`, workspace tests)

No workflow may duplicate these audit commands as independent pre-steps unless
the required-checks entrypoint is updated first. Day-to-day local development
uses `bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast`, which
escalates to the workspace Rust gate when changed files can affect reverse
dependencies.

## Helper Surface Decisions (Sprint 1 Scope)

This section enumerates every script under `scripts/ci/*.sh` (matches `ls scripts/ci/*.sh`) and
records the keep/delete decision plus the active caller evidence.

| Path | Decision | Active caller evidence |
| --- | --- | --- |
| `scripts/ci/apt-install-retry.sh` | keep | `.github/workflows/ci.yml` and `.github/workflows/full-validation.yml` install runner packages |
| `scripts/ci/cargo-deny-audit.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` supply-chain audit section + `.github/workflows/ci.yml` `cargo-deny` job |
| `scripts/ci/cli-output-contract-lint.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` docs-only/full checks list + `nils-cli-verification.sh` docs-only and full passes |
| `scripts/ci/completion-asset-audit.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` full checks list + `nils-cli-verification.sh` step |
| `scripts/ci/completion-freshness-audit.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` full checks list + `nils-cli-verification.sh` step |
| `scripts/ci/completion-flag-parity-audit.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` full checks list + `nils-cli-verification.sh` step |
| `scripts/ci/coverage-badge.sh` | keep | `.github/workflows/ci.yml` `coverage_badge` job |
| `scripts/ci/coverage-summary.sh` | keep | `.github/workflows/full-validation.yml` `coverage` job + `docs/runbooks/workspace-maintenance-reference.md` coverage flow |
| `scripts/ci/crate-naming-audit.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` full checks list + `nils-cli-verification.sh` step |
| `scripts/ci/detect-docs-only.sh` | keep | `.github/workflows/ci.yml` `changes` job + `scripts/ci/tests/detect-docs-only.test.sh` |
| `scripts/ci/detect-release-only.sh` | keep | exact-base policy loaded by `.github/workflows/ci.yml` + `scripts/ci/release-only-checks.sh` + `scripts/ci/tests/detect-release-only.test.sh` |
| `scripts/ci/docs-hygiene-audit.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` full checks list + `nils-cli-verification.sh` docs-only and full passes + `scripts/ci/tests/docs-hygiene-audit.test.sh` |
| `scripts/ci/docs-placement-audit.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` full checks list + `nils-cli-verification.sh` docs-only and full passes |
| `scripts/ci/docs-prose-audit.sh` | keep | `nils-cli-verification.sh` docs-only and full passes + `nils-cli-local-fast.sh` and `nils-cli-scoped-checks.sh` |
| `scripts/ci/file-size-audit.sh` | keep | `nils-cli-verification.sh`, `nils-cli-local-fast.sh` and `nils-cli-scoped-checks.sh` |
| `scripts/ci/fold-devlog.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` post-release fold procedure |
| `scripts/ci/forge-cli-fixture-lint.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` full checks list + `nils-cli-verification.sh` step |
| `scripts/ci/markdownlint-audit.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` full checks list + `nils-cli-verification.sh` docs-only and full passes |
| `scripts/ci/nils-cli-checks-entrypoint.sh` | keep | `.github/workflows/ci.yml` Linux `test_suite` job and shared full-validation jobs + `docs/runbooks/workspace-maintenance-reference.md` local-fast and CI/full commands |
| `scripts/ci/nils-cli-local-fast.sh` | keep | `scripts/ci/nils-cli-checks-entrypoint.sh --local-fast` delegates changed-scope planning/execution here |
| `scripts/ci/nils-cli-scoped-checks.sh` | keep | `scripts/ci/nils-cli-merge-plan-checks.py` invokes the scoped package gate |
| `scripts/ci/nils-cli-verification.sh` | keep | `scripts/ci/nils-cli-checks-entrypoint.sh` and `scripts/ci/nils-cli-local-fast.sh` delegate verification here |
| `scripts/ci/own-compat-audit.sh` | keep | `scripts/ci/nils-cli-verification.sh` full pass + `scripts/ci/nils-cli-local-fast.sh` + `scripts/ci/nils-cli-scoped-checks.sh` + `scripts/ci/prepare-release-bump.sh` (`--release`) + `scripts/ci/tests/own-compat-audit.test.sh` |
| `scripts/ci/prune-corrupt-profraw.sh` | keep | `scripts/ci/nils-cli-verification.sh` instrumented partition run + `scripts/ci/tests/prune-corrupt-profraw.test.sh` |
| `scripts/ci/publish-order-audit.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` full checks list + `nils-cli-verification.sh` step + `scripts/ci/tests/publish-order-audit.test.sh` |
| `scripts/ci/release-tarball-third-party-audit.sh` | keep | `.github/workflows/release.yml` `build` job |
| `scripts/ci/release-only-checks.sh` | keep | exact-base reduced PR lane in `.github/workflows/ci.yml` Linux `test_suite` job + `scripts/ci/tests/release-workflow-contract.test.sh` |
| `scripts/ci/prepare-release-bump.sh` | keep | `.github/workflows/prepare-private-release.yml` canonical release transform + `scripts/ci/tests/prepare-release-bump.test.sh` |
| `scripts/ci/sccache-warmup.sh` | keep | `scripts/ci/nils-cli-local-fast.sh` warms the cache for local checks |
| `scripts/ci/tempdir-leak-audit.sh` | keep | `scripts/ci/nils-cli-local-fast.sh` unconditional static leak gate + `docs/specs/test-temp-directory-policy.md` |
| `scripts/ci/tempdir-leak-probe.sh` | keep | `scripts/ci/nils-cli-local-fast.sh` workspace-test isolation + `docs/specs/test-temp-directory-policy.md` |
| `scripts/ci/tempdir-leak-wrapper.sh` | keep | `scripts/ci/tempdir-leak-probe.sh` runs the isolated command through this wrapper |
| `scripts/ci/test-env-isolation-guard.sh` | keep | `.github/workflows/full-validation.yml` isolation guard + `scripts/ci/nils-cli-local-fast.sh` |
| `scripts/ci/test-env.sh` | keep | sourced by `scripts/ci/nils-cli-checks-entrypoint.sh`, `nils-cli-local-fast.sh`, `nils-cli-scoped-checks.sh` and `nils-cli-verification.sh` |
| `scripts/ci/test-stale-audit.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` full checks list + `nils-cli-verification.sh` step |
| `scripts/ci/third-party-artifacts-audit.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` full checks list + `nils-cli-verification.sh` step + dependabot bump skill |
| `scripts/ci/validate-release-notes.sh` | keep | `.github/workflows/release.yml` `release` job + `.github/workflows/prepare-private-release.yml` + `scripts/ci/tests/release-workflow-contract.test.sh` |
| `scripts/ci/verify-signed-commits.sh` | keep | `lefthook.yml` pre-push hook |
| `scripts/ci/workspace-version-lockstep.sh` | keep | `docs/runbooks/workspace-maintenance-reference.md` full checks list + `nils-cli-verification.sh` step |

## Auxiliary Wrapper / Tooling Decisions

This section lists wrappers and the other CI helpers that a workflow or another script calls:
`.github/scripts/*`, `scripts/ci/*.py` and `scripts/ci/lib/*`. Helpers that the workflow tables
above already name need no row here. Tests and data files (baselines, allowlists, policies and
schemas) are out of scope.

| Path | Decision | Active caller evidence |
| --- | --- | --- |
| `.github/scripts/claude-release-check.cjs` | keep | `.github/workflows/claude-release-check.yml` `plan`, `check` and `publish` jobs |
| `.github/scripts/devlog-fold-admission.cjs` | keep | `.github/workflows/devlog-fold.yml` `fold` job |
| `.github/scripts/devlog-fold-pr.cjs` | keep | `.github/workflows/devlog-fold.yml` `fold` job |
| `.github/scripts/devlog-fold-release.cjs` | keep | `.github/workflows/devlog-fold.yml` `fold` job |
| `.github/scripts/release-macos-retry.cjs` | keep | `.github/workflows/release.yml` hosted Mac retry and summary + `scripts/ci/tests/release-macos-retry.test.cjs` |
| `.github/scripts/release-validation-reuse.cjs` | keep | `.github/workflows/release.yml` authorization/reuse and final validation gate + `scripts/ci/tests/release-ci-gate.test.cjs` |
| `.github/scripts/verify-release-notes.cjs` | keep | `.github/workflows/release.yml` `release` job |
| `scripts/ci/assert-import-audit.py` | keep | `scripts/ci/nils-cli-verification.sh` + `scripts/ci/nils-cli-local-fast.sh` + `scripts/ci/nils-cli-scoped-checks.sh` |
| `scripts/ci/check-release-glibc.py` | keep | `.github/workflows/release.yml` `build` job |
| `scripts/ci/devlog-check.py` | keep | `.github/workflows/ci.yml` `changes` job + `scripts/ci/nils-cli-verification.sh` + `scripts/ci/nils-cli-local-fast.sh` |
| `scripts/ci/fixture-isolation-audit.py` | keep | `scripts/ci/nils-cli-checks-entrypoint.sh` |
| `scripts/ci/gate-reports.py` | keep | `.github/workflows/full-validation.yml` `test` job + `scripts/ci/test-env.sh` + `scripts/ci/tempdir-leak-probe.sh` + `scripts/ci/scoped-coverage-ratchet.py` |
| `scripts/ci/gate-resources.py` | keep | `scripts/ci/nils-cli-checks-entrypoint.sh` + `scripts/ci/nils-cli-verification.sh` + `scripts/ci/nils-cli-local-fast.sh` run themselves through it |
| `scripts/ci/lib/cargo-target-dir.sh` | keep | sourced by `scripts/ci/completion-freshness-audit.sh` + `scripts/ci/completion-flag-parity-audit.sh` to locate binaries under `CARGO_TARGET_DIR` / `cargo metadata` `target_directory` |
| `scripts/ci/lib/ci-build-guard.sh` | keep | sourced by `scripts/ci/nils-cli-verification.sh` + `scripts/ci/nils-cli-scoped-checks.sh` |
| `scripts/ci/lib/doc_classify.py` | keep | imported by `scripts/ci/nils-cli-local-fast.sh` planner + `scripts/ci/detect-docs-only.sh` |
| `scripts/ci/lib/markdown_prose.py` | keep | `scripts/ci/docs-prose-audit.sh` |
| `scripts/ci/lib/merge_plan.py` | keep | imported by `scripts/ci/nils-cli-merge-plan.py` |
| `scripts/ci/lib/node-scope.sh` | keep | sourced by `scripts/ci/nils-cli-verification.sh` + `scripts/ci/markdownlint-audit.sh` |
| `scripts/ci/lib/rust_file_size.py` | keep | `scripts/ci/file-size-audit.sh` + imported by `scripts/ci/assert-import-audit.py` + `scripts/ci/fixture-isolation-audit.py` |
| `scripts/ci/lib/sibling_bins.py` | keep | imported by `scripts/ci/nils-cli-local-fast.sh` + `scripts/ci/nils-cli-scoped-checks.sh` |
| `scripts/ci/lib/target_guard.py` | keep | `scripts/ci/nils-cli-local-fast.sh` |
| `scripts/ci/macos-seat-cache.py` | keep | `.github/workflows/full-validation.yml` `test_macos_partition_p1` and `test_macos_partition_p2` jobs, and all their `test_macos_partition_retry*` jobs |
| `scripts/ci/merge-queue-docs-only.py` | keep | `.github/workflows/ci.yml` `changes` job, loaded from the exact base |
| `scripts/ci/nils-cli-merge-plan-checks.py` | keep | `scripts/ci/nils-cli-checks-entrypoint.sh` + `scripts/ci/nils-cli-macos-clippy.py` |
| `scripts/ci/nils-cli-merge-plan.py` | keep | `scripts/ci/nils-cli-merge-plan-checks.py` |
| `scripts/ci/public-boundary-audit.py` | keep | `scripts/ci/nils-cli-verification.sh` + `scripts/ci/nils-cli-local-fast.sh` + `scripts/ci/nils-cli-scoped-checks.sh` |
| `scripts/ci/scoped-coverage-ratchet.py` | keep | `scripts/ci/nils-cli-scoped-checks.sh` |
| `scripts/ci/slow-test-ratchet.py` | keep | `.github/workflows/ci.yml` `test_suite` job, advisory: names new slow tests and never fails the job + `scripts/ci/nils-cli-verification.sh` baseline check |
| `scripts/ci/tempdir-leak-report.py` | keep | `scripts/ci/tempdir-leak-probe.sh` |
| `scripts/ci/test-shell-portability-audit.py` | keep | `scripts/ci/nils-cli-checks-entrypoint.sh` |
| `scripts/ci/toolchain-pin-audit.py` | keep | `scripts/ci/nils-cli-verification.sh` + `scripts/ci/nils-cli-local-fast.sh` + `scripts/ci/nils-cli-scoped-checks.sh` |
| `wrappers/git-cli` | keep | `README.md` wrapper contributor flow + `git-cli` wrapper behavior |

## Validation Commands

```bash
test -f docs/specs/workspace-ci-entrypoint-inventory-v1.md
ls scripts/ci/*.sh
rg -n 'scripts/ci/|nils-cli-verification' \
  .github/workflows/ci.yml .github/workflows/release.yml .github/workflows/publish-crates.yml \
  DEVELOPMENT.md docs/runbooks/workspace-maintenance-reference.md \
  scripts/ci/nils-cli-verification.sh
rg -n 'canonical|delete|delete-candidate|keep|workflow' docs/specs/workspace-ci-entrypoint-inventory-v1.md
```
