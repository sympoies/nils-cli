#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage:
  scripts/ci/nils-cli-verification.sh [--docs-only] [--help]

Runs the full CI/parity checks from DEVELOPMENT.md:
  - bash scripts/ci/docs-placement-audit.sh --strict
  - bash scripts/ci/docs-hygiene-audit.sh --strict
  - bash scripts/ci/own-compat-audit.sh
  - bash scripts/ci/tests/own-compat-audit.test.sh
  - bash scripts/ci/markdownlint-audit.sh --strict
  - bash scripts/ci/cli-output-contract-lint.sh --strict
  - bash scripts/ci/forge-cli-fixture-lint.sh --strict
  - python3 scripts/ci/public-boundary-audit.py
  - python3 scripts/ci/tests/public-boundary-audit.test.py
  - python3 scripts/ci/toolchain-pin-audit.py
  - python3 scripts/ci/tests/toolchain-pin-audit.test.py
  - bash scripts/ci/tests/node-scope.test.sh
  - bash scripts/ci/tests/install-local-release-binaries.test.sh
  - bash scripts/ci/tests/completion-freshness-audit.test.sh
  - bash scripts/ci/tests/completion-flag-parity-audit.test.sh
  - bash scripts/ci/tests/local-fast-checks.test.sh
  - bash scripts/ci/tests/detect-docs-only.test.sh
  - bash scripts/ci/tests/detect-release-only.test.sh
  - node scripts/ci/tests/release-ci-gate.test.cjs
  - node scripts/ci/tests/peekaboo-release-check.test.cjs
  - python3 scripts/ci/tests/cargo-deny-audit.test.py
  - node scripts/ci/tests/rustsec.test.cjs
  - bash scripts/ci/tests/dependabot-third-party-workflow-contract.test.sh
  - bash scripts/ci/tests/release-workflow-contract.test.sh
  - python3 scripts/ci/tests/merge-plan-metadata.test.py
  - python3 scripts/ci/tests/merge-plan-policy.test.py
  - python3 scripts/ci/tests/scoped-coverage-ratchet.test.py
  - python3 scripts/ci/tests/slow-test-ratchet.test.py
  - python3 scripts/ci/slow-test-ratchet.py --check-baseline
  - bash scripts/ci/tests/shared-helper-adoption-audit.test.sh
  - bash scripts/ci/tests/publish-order-audit.test.sh
  - bash scripts/ci/tests/docs-hygiene-audit.test.sh
  - python3 scripts/ci/assert-import-audit.py
  - python3 scripts/ci/tests/assert-import-audit.test.py
  - bash scripts/ci/tests/file-size-audit.test.sh
  - bash scripts/ci/tests/docs-prose-audit.test.sh
  - bash scripts/ci/tests/prepare-private-release-workflow.test.sh
  - bash scripts/ci/tests/prepare-release-bump.test.sh
  - python3 scripts/ci/tests/merge-lcov.test.py
  - bash scripts/ci/tests/prune-corrupt-profraw.test.sh
  - bash scripts/ci/tests/partition-report-switch.test.sh
  - bash scripts/ci/test-stale-audit.sh --strict
  - bash scripts/ci/tempdir-leak-audit.sh
  - bash scripts/ci/file-size-audit.sh --strict
  - bash scripts/ci/docs-prose-audit.sh --strict
  - bash scripts/ci/workspace-version-lockstep.sh --strict
  - bash scripts/ci/crate-naming-audit.sh
  - bash scripts/ci/publish-order-audit.sh --strict
  - bash scripts/ci/third-party-artifacts-audit.sh --strict
  - bash scripts/ci/completion-asset-audit.sh --strict
  - bash scripts/ci/completion-freshness-audit.sh
  - bash scripts/ci/completion-flag-parity-audit.sh
  - zsh -f tests/zsh/completion.test.zsh
  - cargo fmt --all -- --check
  - cargo clippy --all-targets --all-features -- -D warnings
  - cargo nextest run --profile ci --workspace
  - cargo test --workspace --doc

Modes:
  (default)
    Run full CI/parity checks.
  --docs-only
    Run documentation-only checks:
      - bash scripts/ci/docs-placement-audit.sh --strict
      - bash scripts/ci/docs-hygiene-audit.sh --strict
      - bash scripts/ci/tests/docs-prose-audit.test.sh
      - bash scripts/ci/docs-prose-audit.sh --strict
      - bash scripts/ci/markdownlint-audit.sh --strict
      - bash scripts/ci/cli-output-contract-lint.sh --strict
      - python3 scripts/ci/public-boundary-audit.py
      - python3 scripts/ci/tests/public-boundary-audit.test.py
    Skip fmt/clippy/workspace tests/zsh completion tests.

Environment:
  NILS_CLI_TEST_RUNNER=nextest (default)
    Use cargo-nextest for the workspace tests and cargo for doctests.
  NILS_CLI_TEST_RUNNER=llvm-cov
    Run the workspace tests once under coverage instrumentation instead:
    `cargo llvm-cov nextest --profile ci --workspace --no-fail-fast --lcov
    --output-path target/coverage/lcov.info --fail-under-lines <N>`, then
    `cargo test --workspace --doc`. <N> is NILS_CLI_COVERAGE_FAIL_UNDER_LINES
    (default: 85). Requires cargo-nextest and cargo-llvm-cov.
  NILS_CLI_SKIP_DOCTESTS=1
    With the nextest or llvm-cov runner, skip `cargo test --workspace --doc`.
    For a CI lane whose sibling lane already runs the doc tests.
  NILS_CLI_NEXTEST_PARTITION=count:M/N
    With NILS_CLI_TEST_RUNNER=nextest, run only partition M of N of the plain
    nextest run; no coverage data is produced. With NILS_CLI_TEST_RUNNER=llvm-cov,
    run only partition M of N of the instrumented nextest run and write its
    LCOV report to target/coverage/lcov.info. No audit, script test, fmt, clippy, doc test or
    coverage floor runs: the caller runs those elsewhere and merges the
    partitions' reports with scripts/ci/merge-lcov.py, which enforces the floor.

Exit codes:
  0  all checks passed
  1  a check failed
  2  usage error or missing prerequisites
USAGE
}

original_args=("$@")
docs_only=0
while [[ $# -gt 0 ]]; do
  case "${1:-}" in
    --docs-only)
      docs_only=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown argument: ${1:-}" >&2
      usage >&2
      exit 2
      ;;
    esac
done

required_cmds=(git node npx rg python3)
if [[ "$docs_only" -eq 0 ]]; then
  required_cmds+=(cargo python3 zsh)
fi

for cmd in "${required_cmds[@]}"; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "error: missing required tool on PATH: $cmd" >&2
    exit 2
  fi
done

test_runner="${NILS_CLI_TEST_RUNNER:-nextest}"
if [[ "$docs_only" -eq 0 ]]; then
  case "$test_runner" in
    nextest)
      if ! command -v cargo-nextest >/dev/null 2>&1; then
        echo "error: NILS_CLI_TEST_RUNNER=nextest requires cargo-nextest on PATH" >&2
        exit 2
      fi
      ;;
    llvm-cov)
      if ! command -v cargo-nextest >/dev/null 2>&1 || ! cargo llvm-cov --version >/dev/null 2>&1; then
        echo "error: NILS_CLI_TEST_RUNNER=llvm-cov requires cargo-nextest and cargo-llvm-cov on PATH" >&2
        exit 2
      fi
      ;;
    *)
      echo "error: unsupported NILS_CLI_TEST_RUNNER value: $test_runner (expected 'nextest' or 'llvm-cov')" >&2
      exit 2
      ;;
  esac
fi

repo_root="$(git rev-parse --show-toplevel 2>/dev/null || true)"
if [[ -z "$repo_root" || ! -d "$repo_root" ]]; then
  echo "error: must run inside a git work tree" >&2
  exit 2
fi

cd "$repo_root"

if [[ "$docs_only" -eq 0 && "${NILS_CLI_GATE_ACTIVE:-0}" != "1" ]]; then
  exec python3 "$repo_root/scripts/ci/gate-resources.py" -- "${BASH:-bash}" "$repo_root/scripts/ci/nils-cli-verification.sh" "${original_args[@]}"
fi

source "$repo_root/scripts/ci/test-env.sh"
source "$repo_root/scripts/ci/lib/node-scope.sh"
source "$repo_root/scripts/ci/lib/ci-build-guard.sh"

run() {
  local -a cmd=( "$@" )
  echo "+ ${cmd[*]}"
  if "${cmd[@]}"; then
    return 0
  else
    local code=$?
    echo "error: check failed (exit $code): ${cmd[*]}" >&2
    exit 1
  fi
}

run_doc_tests() {
  if [[ "${NILS_CLI_SKIP_DOCTESTS:-0}" == "1" ]]; then
    echo "skip: cargo test --workspace --doc (NILS_CLI_SKIP_DOCTESTS=1)"
    return 0
  fi
  run_test cargo test --workspace --doc
}

if [[ -n "${NILS_CLI_NEXTEST_PARTITION:-}" ]]; then
  case "$test_runner" in
    nextest)
      run_test cargo nextest run --profile ci --workspace --no-fail-fast \
        --partition "$NILS_CLI_NEXTEST_PARTITION"
      ;;
    llvm-cov)
      run rm -rf target/coverage
      run mkdir -p target/coverage
      # Run and report separately so one unreadable .profraw is dropped (and named)
      # instead of failing the lane after every test passed.
      run_test cargo llvm-cov nextest --profile ci --workspace --no-fail-fast \
        --partition "$NILS_CLI_NEXTEST_PARTITION" --no-report
      run bash scripts/ci/prune-corrupt-profraw.sh \
        "${CARGO_LLVM_COV_TARGET_DIR:-${CARGO_TARGET_DIR:-target}/llvm-cov-target}"
      run cargo llvm-cov report --lcov --output-path target/coverage/lcov.info
      ;;
    *)
      echo "error: NILS_CLI_NEXTEST_PARTITION requires NILS_CLI_TEST_RUNNER=nextest or llvm-cov" >&2
      exit 2
      ;;
  esac
  echo "ok: nextest partition $NILS_CLI_NEXTEST_PARTITION passed"
  exit 0
fi

run python3 scripts/ci/devlog-check.py
run bash scripts/ci/docs-placement-audit.sh --strict
run bash scripts/ci/docs-hygiene-audit.sh --strict
run bash scripts/ci/own-compat-audit.sh
run bash scripts/ci/markdownlint-audit.sh --strict
run bash scripts/ci/cli-output-contract-lint.sh --strict
run bash scripts/ci/forge-cli-fixture-lint.sh --strict
run python3 scripts/ci/public-boundary-audit.py
run python3 scripts/ci/tests/public-boundary-audit.test.py
if [[ "$docs_only" -eq 1 ]]; then
  run bash scripts/ci/tests/docs-prose-audit.test.sh
  run bash scripts/ci/docs-prose-audit.sh --strict
  echo "ok: docs-only nils-cli checks passed"
  exit 0
fi

ci_disk_report "job start"
trap ci_disk_report_on_failure EXIT

run python3 scripts/ci/toolchain-pin-audit.py
run python3 scripts/ci/tests/test-shell-portability-audit.test.py
run python3 scripts/ci/tests/fixture-isolation-audit.test.py
run python3 scripts/ci/tests/toolchain-pin-audit.test.py
run python3 scripts/ci/tests/gate-resources.test.py
run python3 scripts/ci/tests/gate-stale-slice.test.py
run python3 scripts/ci/tests/gate-effective-limits.test.py
run python3 scripts/ci/tests/gate-throttle.test.py
run bash scripts/ci/tests/ci-build-guard.test.sh
run bash scripts/ci/tests/test-env-isolation-guard.test.sh
run python3 scripts/ci/tests/gate-reports.test.py
run python3 scripts/ci/tests/merge-lcov.test.py
run bash scripts/ci/tests/prune-corrupt-profraw.test.sh
run bash scripts/ci/tests/partition-report-switch.test.sh
run python3 scripts/ci/assert-import-audit.py
run python3 scripts/ci/tests/assert-import-audit.test.py
run python3 scripts/ci/tests/merge-plan-ci.test.py
run python3 scripts/ci/tests/scoped-full-audit-parity.test.py
run python3 scripts/ci/tests/scoped-coverage-ratchet.test.py
run python3 scripts/ci/tests/slow-test-ratchet.test.py
run python3 scripts/ci/slow-test-ratchet.py --check-baseline
run python3 scripts/ci/tests/merge-plan-ci-repairs.test.py
run python3 scripts/ci/tests/merge-plan-ci-snapshot.test.py
run bash scripts/ci/tests/test-env.test.sh
run bash scripts/ci/tests/node-scope.test.sh
run bash scripts/ci/tests/install-local-release-binaries.test.sh
run bash scripts/ci/tests/completion-freshness-audit.test.sh
run bash scripts/ci/tests/completion-flag-parity-audit.test.sh
run bash scripts/ci/tests/local-fast-checks.test.sh
run bash scripts/ci/tests/detect-docs-only.test.sh
run bash scripts/ci/tests/detect-release-only.test.sh
run node_scoped node scripts/ci/tests/release-ci-gate.test.cjs
run node_scoped node scripts/ci/tests/release-macos-retry.test.cjs
run node_scoped node scripts/ci/tests/release-tap-update.test.cjs
run node_scoped node scripts/ci/tests/full-validation-gate.test.cjs
run node_scoped node scripts/ci/tests/macos-runner-capacity.test.cjs
run node_scoped node scripts/ci/tests/macos-retry-chains.test.cjs
run node_scoped node scripts/ci/tests/nightly-tracker.test.cjs
run python3 scripts/ci/tests/delivery-workflow.test.py
run python3 scripts/ci/tests/cargo-deny-audit.test.py
run node_scoped node scripts/ci/tests/rustsec.test.cjs
run python3 scripts/ci/tests/macos-clippy.test.py
run python3 scripts/ci/tests/macos-partition-slots.test.py
run python3 scripts/ci/tests/macos-seat-cache.test.py
run node_scoped node scripts/ci/tests/peekaboo-release-check.test.cjs
run bash scripts/ci/tests/dependabot-third-party-workflow-contract.test.sh
run bash scripts/ci/tests/release-workflow-contract.test.sh
run python3 scripts/ci/tests/merge-plan-metadata.test.py
run python3 scripts/ci/tests/merge-plan-policy.test.py
run bash scripts/ci/tests/shared-helper-adoption-audit.test.sh
run bash scripts/ci/tests/publish-order-audit.test.sh
run bash scripts/ci/tests/release-crates-publish.test.sh
run bash scripts/ci/tests/docs-hygiene-audit.test.sh
run bash scripts/ci/tests/own-compat-audit.test.sh
run bash scripts/ci/tests/workspace-test-stale-audit.test.sh
run bash scripts/ci/tests/file-size-audit.test.sh
run bash scripts/ci/tests/docs-prose-audit.test.sh
run bash scripts/ci/tests/prepare-private-release-workflow.test.sh
run python3 scripts/ci/tests/devlog-policy.test.py
run bash scripts/ci/tests/prepare-release-bump.test.sh
run bash scripts/ci/test-stale-audit.sh --strict
# The scoped path runs this audit on every crate change (#5763); the full path
# must not skip it, or a FULL-scoped merge lets its failures onto main.
run bash scripts/ci/tempdir-leak-audit.sh
run bash scripts/ci/file-size-audit.sh --strict
run bash scripts/ci/docs-prose-audit.sh --strict
run bash scripts/ci/workspace-version-lockstep.sh --strict
run bash scripts/ci/crate-naming-audit.sh
run bash scripts/ci/publish-order-audit.sh --strict
run bash scripts/ci/third-party-artifacts-audit.sh --strict
run bash scripts/ci/completion-asset-audit.sh --strict
run bash scripts/ci/completion-freshness-audit.sh
run bash scripts/ci/completion-flag-parity-audit.sh
run zsh -f tests/zsh/completion.test.zsh
run cargo fmt --all -- --check
run cargo clippy --all-targets --all-features -- -D warnings
if [[ "$test_runner" == "nextest" ]]; then
  # Build apart from the run so a linker crash is retried without ever
  # re-running tests; the run below reuses the same build.
  run ci_build_with_linker_retry cargo nextest run --profile ci --workspace --no-run
  ci_disk_report "after build"
  run_test cargo nextest run --profile ci --workspace
  run_doc_tests
else
  # One instrumented run both gates the tests and measures coverage, so a
  # platform needs no second full test run for the coverage floor.
  # --no-fail-fast keeps the full failure inventory, as the coverage gate did.
  run rm -rf target/coverage
  run mkdir -p target/coverage
  run_test cargo llvm-cov nextest --profile ci --workspace --no-fail-fast \
    --lcov --output-path target/coverage/lcov.info \
    --fail-under-lines "${NILS_CLI_COVERAGE_FAIL_UNDER_LINES:-85}"
  run_doc_tests
fi

echo "ok: all nils-cli checks passed"
