#!/usr/bin/env bash
set -euo pipefail

# Self-test for scripts/ci/test-env-isolation-guard.sh.
#
# The guard runs `cargo` under a poisoned environment, so each case puts a fake
# `cargo` first on a PATH that contains no other cargo and checks the guard's
# verdict:
#   - a run that touches nothing passes, and sees none of the caller's variables;
#   - a write under the poisoned HOME, AGENT_HOME, or XDG_STATE_HOME fails;
#   - a run of the inherited auth-sync or remote-auth hook command fails;
#   - a build or test failure fails the guard.

repo_root="$(git rev-parse --show-toplevel 2>/dev/null || true)"
guard="$repo_root/scripts/ci/test-env-isolation-guard.sh"
if [[ -z "$repo_root" || ! -f "$guard" ]]; then
  echo "error: must run inside the nils-cli git work tree" >&2
  exit 2
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/env-guard-selftest.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT
fake_bin="$work/bin"
mkdir -p "$fake_bin" "$work/home" "$work/cargo-home"

# Only the fake cargo may resolve: a failed exec of the fake must not fall
# through to a real toolchain. Tools the guard itself needs live in /usr/bin:/bin.
export PATH="$fake_bin:/usr/bin:/bin"
export HOME="$work/home"
export CARGO_HOME="$work/cargo-home"
export RUSTUP_HOME="$work/cargo-home"
export CARGO_TARGET_DIR="$work/target"

# The fake answers `nextest --version` and `build` quietly; only the test run
# executes the case body.
write_fake_cargo() {
  printf '#!/bin/sh\n[ "$1" = nextest ] && [ "$2" = run ] || exit 0\n%s\n' "$1" >"$fake_bin/cargo"
  chmod +x "$fake_bin/cargo"
  if [[ "$(command -v cargo)" != "$fake_bin/cargo" ]]; then
    echo "FAIL: fake cargo is not the only cargo on PATH" >&2
    exit 1
  fi
}

run_guard() {
  bash "$guard" >"$work/out" 2>"$work/err" && return 0
  return 1
}

expect_pass() {
  local name="$1"
  if ! run_guard; then
    echo "FAIL: $name: guard rejected a hermetic run" >&2
    cat "$work/err" >&2
    exit 1
  fi
  echo "ok: $name"
}

expect_fail() {
  local name="$1" needle="$2"
  if run_guard; then
    echo "FAIL: $name: guard accepted the run" >&2
    exit 1
  fi
  if ! grep -q -- "$needle" "$work/err"; then
    echo "FAIL: $name: missing '$needle' in guard output" >&2
    cat "$work/err" >&2
    exit 1
  fi
  echo "ok: $name"
}

export ENV_GUARD_OUTER_VARIABLE=caller-value
write_fake_cargo 'test -z "${ENV_GUARD_OUTER_VARIABLE-}" && exit 0
exit 3'
expect_pass "hermetic run sees a cleared environment"

# Production code refuses symlinked state paths, so the temp root the guard
# hands to the tests must be symlink-free even when the caller's is not.
mkdir -p "$work/real-tmp"
ln -s "$work/real-tmp" "$work/linked-tmp"
write_fake_cargo 'test "$(realpath "$TMPDIR")" = "$TMPDIR"'
TMPDIR="$work/linked-tmp" expect_pass "a symlinked caller TMPDIR still yields a canonical test temp root"

export NILS_CLI_RUNNER_MAX=3 NEXTEST_TEST_THREADS=2
write_fake_cargo 'test "${NEXTEST_TEST_THREADS-}" = 2'
expect_pass "poisoned nextest run keeps the admitted thread limit"

unset NEXTEST_TEST_THREADS
write_fake_cargo 'test "${NEXTEST_TEST_THREADS-}" = 3'
expect_pass "standalone guard uses the configured runner maximum"
unset NILS_CLI_RUNNER_MAX

write_fake_cargo 'printf x > "$AGENT_HOME/leak"; exit 0'
expect_fail "write under AGENT_HOME is a leak" "changed the poisoned sentinel"

write_fake_cargo 'printf x > "$HOME/leak"; exit 0'
expect_fail "write under HOME is a leak" "changed the poisoned sentinel"

write_fake_cargo 'mkdir -p "$XDG_STATE_HOME/tool" && : > "$XDG_STATE_HOME/tool/lock"; exit 0'
expect_fail "write under XDG_STATE_HOME is a leak" "changed the poisoned sentinel"

write_fake_cargo 'printf x >> "$CODEX_AUTH_FILE"; exit 0'
expect_fail "rewritten credential file is a leak" "changed the poisoned sentinel"

write_fake_cargo '"$CODEX_PROXY_AUTH_SYNC_COMMAND"; exit 0'
expect_fail "inherited auth-sync command ran" "hook command ran"

write_fake_cargo '"$CODEX_AUTH_REMOTE_SSH" host; exit 0'
expect_fail "inherited remote-auth command ran" "hook command ran"

write_fake_cargo 'exit 101'
expect_fail "a run that could not build fails the guard" "exited 101"

export ENV_GUARD_SELECTION='nils-agent-session|lib|'
write_fake_cargo 'printf "%s\n" "fixture test output"; exit 100'
expect_fail "failed library tests fail the guard" 'nils-agent-session (lib) exited 100'
if grep -q 'fixture test output' "$work/out" "$work/err"; then
  echo "FAIL: guard exposed test output" >&2
  exit 1
fi

# A failing run names the failing tests in the gate log, so the cause is
# visible without a rerun; output other than the names stays out of it.
write_fake_cargo 'printf "%s\n" "fixture test output" "        FAIL [   0.3s] nils-agent-session agy::resume_tests::some_case" "  TRY 1 FAIL [   0.3s] nils-agent-session agy::resume_tests::retried_case"
exit 100'
expect_fail "failing test names are reported" 'nils-agent-session agy::resume_tests::some_case'
if ! grep -q 'agy::resume_tests::retried_case' "$work/err"; then
  echo "FAIL: guard did not report a retried failing test" >&2
  exit 1
fi
if grep -q 'fixture test output' "$work/out" "$work/err"; then
  echo "FAIL: guard exposed test output while naming failures" >&2
  exit 1
fi

# The caller's user-manager bus address is infrastructure, not state: tests
# that start a managed tmux runtime need it to reach the systemd user manager,
# as the normal test job does. A caller without one gets none.
export DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/guard-fixture/bus
write_fake_cargo 'test "${DBUS_SESSION_BUS_ADDRESS-}" = unix:path=/run/user/guard-fixture/bus'
expect_pass "the user-manager bus address reaches the tests"
unset DBUS_SESSION_BUS_ADDRESS
write_fake_cargo 'test -z "${DBUS_SESSION_BUS_ADDRESS+set}"'
expect_pass "an absent bus address stays absent"

# Cargo keeps CARGO_HOME so its toolchain/config is available, but the guard
# points XDG_CACHE_HOME at a poison sentinel. Model the configured sccache
# wrapper writing its cache there when no isolated RUSTC_WRAPPER is supplied.
printf '[build]\nrustc-wrapper = "sccache"\n' >"$CARGO_HOME/config.toml"
export ENV_GUARD_SELECTION='nils-test-support|lib|'
write_fake_cargo 'if grep -q sccache "$CARGO_HOME/config.toml" && [ "${RUSTC_WRAPPER-__unset__}" != "" ]; then
  mkdir -p "$XDG_CACHE_HOME/sccache" || exit 1
  printf x > "$XDG_CACHE_HOME/sccache/cache-entry" || exit 1
fi
exit 0'
expect_pass "configured sccache cache writes stay outside poisoned XDG"
unset ENV_GUARD_SELECTION

echo "ok: test environment isolation guard"
