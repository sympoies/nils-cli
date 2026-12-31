#!/usr/bin/env bash
set -euo pipefail

if (( BASH_VERSINFO[0] < 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] < 4) )); then
  echo 'error: Bash 4.4 or newer is required; install it and invoke this script with that bash.' >&2
  exit 2
fi

# Nested scripts invoke bash by name, but other commands must retain PATH order.
bash_dir="$(mktemp -d)"
trap 'rm -rf "$bash_dir"' EXIT
bash_path="$(cd "$(dirname "$BASH")" && pwd -P)/$(basename "$BASH")"
ln -s "$bash_path" "$bash_dir/bash"
PATH="$bash_dir:$PATH"
export PATH

usage() {
  cat <<'USAGE'
Usage:
  scripts/ci/nils-cli-checks-entrypoint.sh [--xvfb] [--local-fast] [--with-coverage] [verification args...]

Description:
  Canonical cross-platform entrypoint for local-fast and CI verification jobs.
  - By default, runs the full CI parity stack through
    scripts/ci/nils-cli-verification.sh
  - Reuses the current Bash interpreter so nested audit scripts run with the same shell version.
  - Optionally wraps execution with xvfb-run for Linux runners.
  - Runs the local fast changed-scope gate with --local-fast; this is the
    default day-to-day development and pre-PR path.
  - Optionally runs the coverage gate and summary after the full CI stack.

Options:
  --xvfb             Run checks under `xvfb-run -a`
  --ci-merge-plan    Consume the trusted-base affected plan for the exact
                     pull_request or merge_group event and checkout.
  --local-fast       Run fast local changed-scope validation instead of the
                     full CI/parity script. Pass --base <ref>,
                     --plan-only, or --changed-file <path> through to
                     scripts/ci/nils-cli-local-fast.sh.
  --with-coverage    Run coverage gate after the full CI stack:
                     cargo llvm-cov nextest --profile ci --workspace --no-fail-fast --lcov \
                       --output-path target/coverage/lcov.info --fail-under-lines <N>
                     bash scripts/ci/coverage-summary.sh target/coverage/lcov.info
                     cargo test --workspace --doc
  -h, --help         Show this help

Environment:
  NILS_CLI_GATE_SLOTS                 Concurrent gates per user/host (default: 1).
  NILS_CLI_GATE_TIMEOUT_SECONDS       Best-effort queue timeout in seconds (default: 3600).
                                     Successful gate admission can win at the deadline.
  NILS_CLI_RUNNER_MAX                 Contained runners and test threads (default: 1-2,
                                     derived from CPU count and available memory).
  CARGO_BUILD_JOBS                   Compilation jobs (default: 1).
  NILS_CLI_GATE_MEMORY_MAX_GIB         Linux gate memory cap (default: 16).
  NILS_CLI_GATE_MEMORY_HIGH_GIB        Linux throttle threshold (default: 75% of cap).
  NILS_CLI_GATE_MIN_AVAILABLE_GIB      Linux admission memory floor (default: 20).
  NILS_CLI_COVERAGE_FAIL_UNDER_LINES
    Override coverage threshold used with --with-coverage (default: 85).
USAGE
}

# A rustup toolchain is usually only added to PATH by interactive shell
# profiles, so a non-interactive runner (for example an agent tool shell or a
# minimal cron environment) can have a working toolchain that this entrypoint
# cannot see. Resolve the default rustup bin directory before any cargo use so
# the declared validation command works without a caller-side PATH prefix.
if ! command -v cargo >/dev/null 2>&1 && [[ -x "${CARGO_HOME:-$HOME/.cargo}/bin/cargo" ]]; then
  PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
  export PATH
fi

original_args=("$@")
use_xvfb=0
with_coverage=0
docs_only=0
plan_only=0
local_fast=0
ci_merge_plan=0
local_fast_arg_seen=0
declare -a verify_args=()
declare -a local_fast_args=()
while [[ $# -gt 0 ]]; do
  case "${1:-}" in
    --xvfb)
      use_xvfb=1
      shift
      ;;
    --with-coverage)
      with_coverage=1
      shift
      ;;
    --ci-merge-plan)
      ci_merge_plan=1
      shift
      ;;
    --local-fast)
      local_fast=1
      shift
      ;;
    --base|--changed-file)
      if [[ $# -lt 2 ]]; then
        echo "error: ${1:-} requires a value" >&2
        exit 2
      fi
      local_fast_arg_seen=1
      local_fast_args+=("${1:-}" "${2:-}")
      shift 2
      ;;
    --plan-only)
      plan_only=1
      local_fast_arg_seen=1
      local_fast_args+=("$1")
      shift
      ;;
    --base=*|--changed-file=*)
      local_fast_arg_seen=1
      local_fast_args+=("${1:-}")
      shift
      ;;
    --docs-only)
      docs_only=1
      verify_args+=("--docs-only")
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      verify_args+=("${1:-}")
      shift
      ;;
  esac
done

if [[ "$local_fast" -eq 0 && "$local_fast_arg_seen" -eq 1 ]]; then
  echo "error: --base, --changed-file, and --plan-only require --local-fast" >&2
  exit 2
fi
if [[ "$ci_merge_plan" -eq 1 && ( "$local_fast" -eq 1 || "$docs_only" -eq 1 || "$with_coverage" -eq 1 || "${#verify_args[@]}" -ne 0 ) ]]; then
  echo "error: --ci-merge-plan cannot be combined with another validation mode" >&2
  exit 2
fi

repo_root="$(git rev-parse --show-toplevel 2>/dev/null || true)"
if [[ -z "$repo_root" || ! -d "$repo_root" ]]; then
  echo "error: must run inside a git work tree" >&2
  exit 2
fi
cd "$repo_root"

source "$repo_root/scripts/ci/test-env.sh"

verify_script="./scripts/ci/nils-cli-verification.sh"
local_fast_script="./scripts/ci/nils-cli-local-fast.sh"
if [[ ! -f "$verify_script" ]]; then
  echo "error: missing required checks script: $verify_script" >&2
  exit 2
fi

bash_bin="${BASH:-}"
if [[ -z "$bash_bin" || ! -x "$bash_bin" ]]; then
  bash_bin="$(command -v bash || true)"
fi
if [[ -z "$bash_bin" || ! -x "$bash_bin" ]]; then
  echo "error: bash not found on PATH" >&2
  exit 2
fi

run() {
  local -a cmd=( "$@" )
  echo "+ ${cmd[*]}"
  if "${cmd[@]}"; then
    return 0
  else
    local code=$?
    echo "error: check failed (exit $code): ${cmd[*]}" >&2
    # Local-fast performs its own gate admission after planning.
    if [[ "${2:-}" == "$local_fast_script" && ( "$code" -eq 75 ||
          ( "$code" -eq 2 && -v NILS_CLI_GATE_UPGRADE_LOCK ) ) ]]; then
      exit "$code"
    fi
    exit 1
  fi
}

# Run before mode dispatch so PR affected plans also inspect embedded test shell.
run python3 scripts/ci/test-shell-portability-audit.py
run python3 scripts/ci/fixture-isolation-audit.py

if [[ "$local_fast" -eq 1 ]]; then
  if [[ "$with_coverage" -eq 1 ]]; then
    echo "error: --local-fast cannot be used with --with-coverage" >&2
    exit 2
  fi
  if [[ "$docs_only" -eq 1 ]]; then
    echo "error: --local-fast cannot be used with --docs-only" >&2
    exit 2
  fi
  if [[ ! -f "$local_fast_script" ]]; then
    echo "error: missing local fast checks script: $local_fast_script" >&2
    exit 2
  fi
  run "$bash_bin" "$local_fast_script" "${local_fast_args[@]}"
  exit 0
fi

declare -a cmd=( "$bash_bin" "$verify_script" "${verify_args[@]}" )
if [[ "$use_xvfb" -eq 1 ]]; then
  if ! command -v xvfb-run >/dev/null 2>&1; then
    echo "error: --xvfb requested but xvfb-run is not available on PATH" >&2
    exit 2
  fi
  cmd=(xvfb-run -a "${cmd[@]}")
fi

# Local-fast owns admission after planning its mode. Full code gates enter
# here; docs-only checks and usage failures do not launch compile/test work.
if [[ "${NILS_CLI_GATE_ACTIVE:-0}" != "1" && "$docs_only" -eq 0 ]]; then
  python3 "$repo_root/scripts/ci/gate-resources.py" -- "$bash_bin" "$repo_root/scripts/ci/nils-cli-checks-entrypoint.sh" "${original_args[@]}"
  exit $?
fi

if [[ "$ci_merge_plan" -eq 1 ]]; then
  ci_plan_cmd=(python3 scripts/ci/nils-cli-merge-plan-checks.py --bash "$bash_bin")
  if [[ "$use_xvfb" -eq 1 ]]; then
    ci_plan_cmd=(xvfb-run -a "${ci_plan_cmd[@]}")
  fi
  run "${ci_plan_cmd[@]}"
  exit 0
fi

run "${cmd[@]}"

if [[ "$with_coverage" -eq 0 ]]; then
  exit 0
fi

if [[ "$docs_only" -eq 1 ]]; then
  echo "error: --with-coverage cannot be used with --docs-only" >&2
  exit 2
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "error: cargo is required for --with-coverage" >&2
  exit 2
fi

if ! cargo llvm-cov --version >/dev/null 2>&1; then
  echo "error: cargo-llvm-cov is required for --with-coverage" >&2
  exit 2
fi

# Keep this floor aligned with CI: NILS_CLI_COVERAGE_FAIL_UNDER_LINES on the
# `test_macos` "Nils CLI checks" step in .github/workflows/ci.yml, and the
# llvm-cov runner default in nils-cli-verification.sh.
coverage_fail_under="${NILS_CLI_COVERAGE_FAIL_UNDER_LINES:-85}"

run mkdir -p target/coverage
run_test cargo llvm-cov nextest --profile ci --workspace --no-fail-fast --lcov --output-path target/coverage/lcov.info --fail-under-lines "$coverage_fail_under"
run bash scripts/ci/coverage-summary.sh target/coverage/lcov.info
run_test cargo test --workspace --doc

echo "ok: full CI/parity checks + coverage gate passed"
