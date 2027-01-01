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

# The guard reads the rest of its caller's environment, and an inherited value
# must not change what these cases observe: a caller runtime directory is
# never removed by the guard, and ENV_GUARD_KEEP would keep every directory.
# Each case that needs one of these sets it inline.
unset XDG_RUNTIME_DIR ENV_GUARD_KEEP ENV_GUARD_SELECTION ENV_GUARD_CARGO_ARGS
unset TMPDIR CARGO_BUILD_JOBS NEXTEST_TEST_THREADS NILS_CLI_RUNNER_MAX
unset DBUS_SESSION_BUS_ADDRESS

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

# The runtime directory the guard hands the tests has to be able to host the
# private app-server socket. The two codex_account resume_preparation tests
# allocate exactly that socket, at
#
#   <XDG_RUNTIME_DIR>/agent-session/cx-<namespace>.sock
#
# "/agent-session/cx-" is 17 bytes, the namespace renders as
# RUNTIME_NAMESPACE_BYTES * 2 = 16 hex digits, and ".sock" is 5, so the socket
# adds 38 bytes to the runtime directory. The directory must fit in whichever
# of the two applicable limits is smaller: the 103 path bytes macOS leaves in a
# 104-byte sun_path after the terminating NUL, and the workspace's own budget.
socket_suffix_bytes=$((17 + 16 + 5))
macos_socket_path_bytes=$((104 - 1))
workspace_socket_budget_bytes=100
socket_path_budget=$macos_socket_path_bytes
if [[ "$workspace_socket_budget_bytes" -lt "$socket_path_budget" ]]; then
  socket_path_budget=$workspace_socket_budget_bytes
fi
max_runtime_dir_bytes=$((socket_path_budget - socket_suffix_bytes))

# The guard clears the environment, so a fake can only report what it saw
# through literal paths the harness reads back after the run. It records the
# resolved path and the mode as well: the guard removes its own runtime
# directory before the harness can inspect it, and both properties matter.
observe_runtime_dir() {
  write_fake_cargo "dir=\${XDG_RUNTIME_DIR-}
printf '%s\n' \"\$dir\" >'$work/observed'
printf '%s\n' \"\$(realpath \"\$dir\")\" >'$work/observed-resolved'
ls -ld \"\$dir\" | cut -c 2-10 >'$work/observed-mode'"
}

expect_usable_runtime_dir() {
  local name="$1" dir
  dir="$(cat "$work/observed")"
  if [[ "$dir" != /* ]]; then
    echo "FAIL: $name: the tests saw no absolute runtime directory" >&2
    exit 1
  fi
  if [[ ${#dir} -gt "$max_runtime_dir_bytes" ]]; then
    echo "FAIL: $name: the runtime directory is ${#dir} bytes; the socket needs it within $max_runtime_dir_bytes" >&2
    exit 1
  fi
  # Production code refuses a runtime directory that contains a symlink.
  if [[ "$(cat "$work/observed-resolved")" != "$dir" ]]; then
    echo "FAIL: $name: the runtime directory contains a symlink" >&2
    exit 1
  fi
  # Production code refuses one that is not private to its owner.
  if [[ "$(cat "$work/observed-mode")" != "rwx------" ]]; then
    echo "FAIL: $name: the runtime directory is not mode 0700" >&2
    exit 1
  fi
  echo "ok: $name"
}

expect_runtime_dir_removed() {
  local name="$1" dir
  dir="$(cat "$work/observed")"
  if [[ -z "$dir" ]]; then
    echo "FAIL: $name: the guard did not report a runtime directory" >&2
    exit 1
  fi
  if [[ -e "$dir" ]]; then
    echo "FAIL: $name: the runtime directory outlived the run" >&2
    exit 1
  fi
  echo "ok: $name"
}

# A caller temp directory can be long enough that the socket name no longer
# fits beside it, so the guard must not nest its runtime directory under it.
long_component="$(printf 'x%.0s' {1..120})"
long_tmp="$work/$long_component/$long_component"
mkdir -p "$long_tmp"
export ENV_GUARD_SELECTION='nils-agent-session|lib|'
observe_runtime_dir
TMPDIR="$long_tmp" expect_pass "a long caller temp directory still runs the guard"
expect_usable_runtime_dir "the runtime directory leaves room for the socket beside a long caller temp directory"
expect_runtime_dir_removed "a passing run removes the runtime directory"

# An empty value is not a usable directory either; it must fall back the same
# way an unset one does.
observe_runtime_dir
XDG_RUNTIME_DIR= expect_pass "an empty caller runtime directory still runs the guard"
expect_usable_runtime_dir "an empty caller runtime directory falls back to a usable one"

# A directory the caller supplied is the caller's: it is used as given and the
# guard leaves it alone.
caller_runtime="$work/caller-runtime"
mkdir -p "$caller_runtime"
observe_runtime_dir
XDG_RUNTIME_DIR="$caller_runtime" expect_pass "a caller-supplied runtime directory still runs the guard"
observed="$(cat "$work/observed")"
if [[ "$observed" != "$caller_runtime" ]]; then
  echo "FAIL: the guard replaced the caller's runtime directory with '$observed'" >&2
  exit 1
fi
if [[ ! -d "$caller_runtime" ]]; then
  echo "FAIL: the guard removed the caller's runtime directory" >&2
  exit 1
fi
echo "ok: a caller-supplied runtime directory is used unchanged and kept"

# A failing run tears the run's directories down as well.
write_fake_cargo "printf '%s\n' \"\${XDG_RUNTIME_DIR-}\" >'$work/observed'
exit 7"
expect_fail "a failing run fails the guard" "exited 7"
expect_runtime_dir_removed "a failing run removes the runtime directory"

# A setup failure after the first run directory exists must tear every
# directory the run created down as well, and still exit non-zero. A fake
# `chmod` first on PATH records the runtime directory the guard asks it to
# set and then fails, after the run root already exists. Asserting on the
# directory the guard itself recorded keeps the case immune to other guard
# runs starting or finishing on a shared host in between.
fail_setup_bin="$work/fail-bin"
mkdir -p "$fail_setup_bin"
cat >"$fail_setup_bin/chmod" <<EOF
#!/bin/sh
last=
for last in "\$@"; do :; done
printf '%s\n' "\$last" >'$work/chmod-target'
exit 1
EOF
chmod +x "$fail_setup_bin/chmod"
setup_tmp="$work/setup-fail-tmp"
mkdir -p "$setup_tmp"
if PATH="$fail_setup_bin:$PATH" TMPDIR="$setup_tmp" bash "$guard" >"$work/out" 2>"$work/err"; then
  echo "FAIL: a setup failure reported success" >&2
  exit 1
fi
if [[ ! -s "$work/chmod-target" ]]; then
  echo "FAIL: the setup failure never reached the runtime directory chmod" >&2
  exit 1
fi
if [[ -e "$(cat "$work/chmod-target")" ]]; then
  echo "FAIL: a setup failure left the guard runtime directory behind" >&2
  exit 1
fi
if [[ -n "$(find "$setup_tmp" -maxdepth 1 -name 'nils-env-guard.*')" ]]; then
  echo "FAIL: a setup failure left a guard directory under the run temp dir" >&2
  exit 1
fi
echo "ok: a setup failure removes every directory the run created"

# Bash defers a trapped signal until the foreground command returns, so the
# fake holds the run open until the harness releases it after the interruption.
# The fake is /bin/sh, so its wait stays POSIX.
write_fake_cargo "printf '%s\n' \"\${XDG_RUNTIME_DIR-}\" >'$work/observed'
printf x >'$work/started'
waited=0
while [ \"\$waited\" -lt 100 ]; do
  test -e '$work/released' && break
  sleep 0.1
  waited=\$((waited + 1))
done
exit 0"
bash "$guard" >"$work/out" 2>"$work/err" &
guard_pid=$!
reached=0
for _ in {1..100}; do
  [[ -e "$work/started" ]] && reached=1 && break
  sleep 0.1
done
if [[ "$reached" != 1 ]]; then
  echo "FAIL: the interrupted run never reached the tests" >&2
  cat "$work/err" >&2
  kill -TERM "$guard_pid" 2>/dev/null
  printf x >"$work/released"
  wait "$guard_pid" 2>/dev/null || true
  exit 1
fi
kill -TERM "$guard_pid"
printf x >"$work/released"
set +e
wait "$guard_pid"
interrupted=$?
set -e
if [[ "$interrupted" -eq 0 ]]; then
  echo "FAIL: an interrupted run reported success" >&2
  exit 1
fi
expect_runtime_dir_removed "an interrupted run removes the runtime directory and still fails"
unset ENV_GUARD_SELECTION

echo "ok: test environment isolation guard"
