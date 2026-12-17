#!/usr/bin/env bash
set -euo pipefail

# Self-test for NILS_CLI_SKIP_PARTITION_REPORT in nils-cli-verification.sh.
#
# The script runs in a throwaway git repo with stub cargo and cargo-nextest
# binaries that record their invocations. Locks: switch on -> the partition
# runs but neither the profraw prune nor `cargo llvm-cov report` does; switch
# absent -> both run.

repo_root="$(git rev-parse --show-toplevel)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

fixture="$work/repo"
mkdir -p "$fixture/scripts" "$work/bin"
cp -R "$repo_root/scripts/ci" "$fixture/scripts/ci"
git -C "$fixture" init -q
printf '%s\n' 'echo "prune $*" >>"$CALLS"' >"$fixture/scripts/ci/prune-corrupt-profraw.sh"
printf '%s\n' '#!/usr/bin/env bash' 'echo "cargo $*" >>"$CALLS"' >"$work/bin/cargo"
printf '%s\n' '#!/usr/bin/env bash' 'exit 0' >"$work/bin/cargo-nextest"
chmod +x "$work/bin/cargo" "$work/bin/cargo-nextest"

fail() {
  echo "assertion failed: $*" >&2
  exit 1
}

run_partition() {
  local calls="$1"
  shift
  : >"$calls"
  (
    cd "$fixture"
    env PATH="$work/bin:$PATH" CALLS="$calls" NILS_CLI_GATE_ACTIVE=1 \
      NILS_CLI_TEST_RUNNER=llvm-cov NILS_CLI_NEXTEST_PARTITION=count:1/2 "$@" \
      bash scripts/ci/nils-cli-verification.sh >"$calls.out" 2>&1
  ) || { cat "$calls.out" >&2; fail "partition run failed"; }
}

# Case 1: switch on -> partition runs, no prune, no report.
calls="$work/on.calls"
run_partition "$calls" NILS_CLI_SKIP_PARTITION_REPORT=1
grep -q 'llvm-cov nextest' "$calls" || fail "switch on: partition did not run"
! grep -q '^prune' "$calls" || fail "switch on: prune ran"
! grep -q 'llvm-cov report' "$calls" || fail "switch on: report ran"

# Case 2: switch absent -> prune and report both run.
calls="$work/off.calls"
run_partition "$calls"
grep -q 'llvm-cov nextest' "$calls" || fail "switch absent: partition did not run"
grep -q '^prune' "$calls" || fail "switch absent: prune did not run"
grep -q 'llvm-cov report --lcov' "$calls" || fail "switch absent: report did not run"

echo "ok: partition report switch tests passed"
