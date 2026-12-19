#!/usr/bin/env bash
set -euo pipefail

# Self-test for NILS_CLI_NEXTEST_PARTITION in nils-cli-verification.sh.
#
# The script runs in a throwaway git repo with stub cargo and cargo-nextest
# binaries that record their invocations. Locks: the llvm-cov runner prunes
# profraw and writes the LCOV report; the nextest runner runs a plain partition
# with no coverage steps.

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

# Case 1: instrumented runner -> prune and report both run.
calls="$work/off.calls"
run_partition "$calls"
grep -q 'llvm-cov nextest' "$calls" || fail "instrumented: partition did not run"
grep -q '^prune' "$calls" || fail "instrumented: prune did not run"
grep -q 'llvm-cov report --lcov' "$calls" || fail "instrumented: report did not run"

# Case 2: plain nextest runner -> uninstrumented partition, no coverage steps.
calls="$work/plain.calls"
run_partition "$calls" NILS_CLI_TEST_RUNNER=nextest
grep -q 'cargo nextest run --profile ci --workspace --no-fail-fast --partition count:1/2' "$calls" \
  || fail "plain: partition did not run"
! grep -q 'llvm-cov' "$calls" || fail "plain: llvm-cov ran"
! grep -q '^prune' "$calls" || fail "plain: prune ran"
grep -q 'ok: nextest partition count:1/2 passed' "$calls.out" || fail "plain: missing success line"

echo "ok: partition report switch tests passed"
