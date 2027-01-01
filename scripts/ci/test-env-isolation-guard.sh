#!/usr/bin/env bash
# Guard: representative tests must not touch the developer's real agent state.
#
# Runs selected cargo tests under `env -i` with a poisoned environment: every
# home/config variable points at a sentinel directory, and the auth-sync and
# remote-auth hooks are commands that record a hit. A hermetic test never
# reads or writes those locations nor runs those commands, so afterwards every
# sentinel must be byte-for-byte unchanged and no hit may be recorded.
#
# Usage: scripts/ci/test-env-isolation-guard.sh [--list]
#   --list   print the representative test selection and exit
#
# Build and test failures also fail the guard. Test output is kept out of the
# gate log because it may echo fixture data; only the names of the failing
# tests are printed.
#
# Environment:
#   ENV_GUARD_CARGO_ARGS  extra arguments for `cargo nextest run` (for example --offline)
#   ENV_GUARD_SELECTION   newline-separated package|target|filter entries replacing the default
#   ENV_GUARD_KEEP=1      keep the sentinel root and the guard-created runtime
#                         directory after the run for inspection; a directory
#                         the caller supplied is never kept or removed here
#   NEXTEST_TEST_THREADS  test thread limit, defaulting to NILS_CLI_RUNNER_MAX when set
set -euo pipefail

# package (or `workspace`)|test target|test name filter. The target is a test binary name, `lib`
# for the unit tests, or `all` for every target of the package.
SELECTION=(
  "nils-test-support|lib|"
  "nils-codex-cli|all|"
  "nils-secrets|all|"
  "nils-agent-session|lib|"
  "nils-agent-session|integration|"
  "nils-agent-session|startup_failure|"
  "nils-agent-hook|lib|"
  "nils-agent-runtime|lib|"
  "nils-forge-cli|integration|"
)

# A caller can replace the selection with newline-separated entries in the same
# format, for example to run whole packages under the poisoned environment.
if [[ -n "${ENV_GUARD_SELECTION:-}" ]]; then
  SELECTION=()
  while IFS= read -r line; do
    [[ -n "$line" ]] && SELECTION+=("$line")
  done <<<"$ENV_GUARD_SELECTION"
fi

if [[ "${1:-}" == "--list" ]]; then
  printf '%s\n' "${SELECTION[@]}"
  exit 0
fi

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
real_cargo_home="${CARGO_HOME:-${HOME:?HOME is required to locate cargo}/.cargo}"
real_rustup_home="${RUSTUP_HOME:-${HOME}/.rustup}"

# The traps must exist before the first directory is created: a failed mktemp,
# path resolution or chmod partway through setup would otherwise leave the
# directories this run already created behind. Both owned paths start empty,
# and cleanup skips an empty one. A caller-supplied XDG_RUNTIME_DIR only ever
# reaches `test_runtime_dir`, never `guard_runtime`, so cleanup cannot remove
# the caller's directory.
root=""
guard_runtime=""
# A run tears its directories down like any other exit, interrupted or not, and
# still reports failure: the signal traps exit non-zero, which runs this one.
cleanup() {
  trap - EXIT INT TERM
  if [[ "${ENV_GUARD_KEEP:-0}" != 1 ]]; then
    if [[ -n "$guard_runtime" ]]; then
      rm -rf -- "$guard_runtime"
    fi
    if [[ -n "$root" ]]; then
      rm -rf -- "$root"
    fi
  fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Record each owned path as soon as mktemp returns it, before resolving or
# changing it, so a failure between the two steps still removes the directory.
root="$(mktemp -d "${TMPDIR:-/tmp}/nils-env-guard.XXXXXX")"
# The tests' TMPDIR lives under this root. Production code refuses state paths
# that contain a symlink, so resolve any symlink in the caller's TMPDIR here.
resolved_root="$(cd -P -- "$root" && pwd -P)"
root="$resolved_root"

# A private app-server socket sits at <XDG_RUNTIME_DIR>/agent-session/cx-<hex>,
# 38 bytes past the runtime directory, and a host whose temp path is already
# long leaves no room for it beside a directory nested under that path. So the
# guard makes its own short runtime directory under /tmp rather than nesting one
# under the caller's TMPDIR. Production code refuses a runtime directory that is
# a symlink or reachable by group or other, so resolve the symlink in /tmp and
# keep the mode at 0700. A caller-supplied XDG_RUNTIME_DIR is used unchanged;
# `guard_runtime` stays empty for it so cleanup leaves the caller's directory.
if [[ -n "${XDG_RUNTIME_DIR:-}" ]]; then
  test_runtime_dir="$XDG_RUNTIME_DIR"
else
  guard_runtime="$(mktemp -d /tmp/nils-env-guard.XXXXXX)"
  resolved_runtime="$(cd -P -- "$guard_runtime" && pwd -P)"
  guard_runtime="$resolved_runtime"
  chmod 700 "$guard_runtime"
  test_runtime_dir="$guard_runtime"
fi

sentinels="$root/sentinels"
scratch="$root/scratch"
mkdir -p "$sentinels" "$scratch/tmp" "$root/bin"

sentinel_dirs=(home agent-home codex-home claude-home xdg-config xdg-state xdg-data xdg-cache secret-dir)
for dir in "${sentinel_dirs[@]}"; do
  mkdir -p "$sentinels/$dir"
done
# Canary credential files: present so a test that copies or rewrites them is caught.
printf '%s\n' '{"canary":"guard-auth-canary"}' >"$sentinels/codex-home/auth.json"
printf '%s\n' '[user]' >"$sentinels/git-config"

# Any command a test runs through an inherited hook records a hit.
hit_command="$root/bin/poison-hit"
cat >"$hit_command" <<EOF
#!/bin/sh
printf '%s\n' "\$0 \$*" >>"$sentinels/hits"
EOF
chmod +x "$hit_command"

# One line per entry: path, type, size, mtime, and a content digest for files.
snapshot() {
  python3 -I - "$sentinels" <<'PY'
import hashlib, os, sys

root = sys.argv[1]
rows = []
for base, dirs, files in os.walk(root):
    for name in dirs + files:
        path = os.path.join(base, name)
        info = os.lstat(path)
        digest = ""
        if os.path.isfile(path) and not os.path.islink(path):
            with open(path, "rb") as handle:
                digest = hashlib.sha256(handle.read()).hexdigest()
        rows.append(f"{os.path.relpath(path, root)}\t{info.st_mode:o}\t{info.st_size}\t{info.st_mtime_ns}\t{digest}")
print("\n".join(sorted(rows)))
PY
}

# DBUS_SESSION_BUS_ADDRESS is forwarded when set: tests that start a managed
# tmux runtime reach the systemd user manager through it, as the normal test
# job's environment provides. It names no state location.
# Empty RUSTC_WRAPPER overrides Cargo's build.rustc-wrapper config, preventing
# a user sccache cache from writing under the poisoned XDG_CACHE_HOME sentinel.
poisoned_env() {
  local nextest_threads="${NEXTEST_TEST_THREADS:-${NILS_CLI_RUNNER_MAX:-}}"
  env -i \
    PATH="$PATH" \
    LANG=C.UTF-8 \
    TERM=dumb \
    TMPDIR="$scratch/tmp" \
    XDG_RUNTIME_DIR="$test_runtime_dir" \
    CARGO_HOME="$real_cargo_home" \
    RUSTUP_HOME="$real_rustup_home" \
    CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$repo_root/target}" \
    CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" \
    ${nextest_threads:+"NEXTEST_TEST_THREADS=$nextest_threads"} \
    RUSTC_WRAPPER="" \
    HOME="$sentinels/home" \
    AGENT_HOME="$sentinels/agent-home" \
    CODEX_HOME="$sentinels/codex-home" \
    CODEX_AUTH_FILE="$sentinels/codex-home/auth.json" \
    CODEX_SECRET_DIR="$sentinels/secret-dir" \
    CODEX_SECRET_CACHE_DIR="$sentinels/secret-dir" \
    CLAUDE_CONFIG_DIR="$sentinels/claude-home" \
    CLAUDE_HOME="$sentinels/claude-home" \
    GIT_CONFIG_GLOBAL="$sentinels/git-config" \
    XDG_CONFIG_HOME="$sentinels/xdg-config" \
    XDG_STATE_HOME="$sentinels/xdg-state" \
    XDG_DATA_HOME="$sentinels/xdg-data" \
    XDG_CACHE_HOME="$sentinels/xdg-cache" \
    ${DBUS_SESSION_BUS_ADDRESS:+"DBUS_SESSION_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS"} \
    CODEX_PROXY_AUTH_SYNC_ENABLED=true \
    CODEX_PROXY_AUTH_SYNC_COMMAND="$hit_command" \
    CODEX_AUTH_REMOTE_SSH="$hit_command" \
    CODEX_AUTH_REMOTE_NAME=guard-remote \
    CODEX_AUTH_REMOTE_REFRESH=true "$@"
}

if ! poisoned_env cargo nextest --version >/dev/null 2>&1; then
  printf 'env-guard: FAIL: cargo-nextest is required\n' >&2
  exit 1
fi

# Binaries owned by other packages must exist before a package-scoped run.
printf 'env-guard: cargo build -p nils-agent-hook -p nils-agent-session --bins\n' >&2
poisoned_env cargo build -p nils-agent-hook -p nils-agent-session --bins >"$scratch/build.log" 2>&1 || {
  printf 'env-guard: FAIL: helper binaries did not build\n' >&2
  exit 1
}

before="$(snapshot)"
status=0
leaked=()
for entry in "${SELECTION[@]}"; do
  IFS='|' read -r package target filter <<<"$entry"
  args=(nextest run --profile ci --no-fail-fast)
  # `workspace` selects every package.
  if [[ "$package" == workspace ]]; then
    args+=(--workspace)
  else
    args+=(-p "$package")
  fi
  case "$target" in
    all) ;;
    lib) args+=(--lib) ;;
    bins) args+=(--bins) ;;
    *) args+=(--test "$target") ;;
  esac
  # shellcheck disable=SC2206
  args+=(${ENV_GUARD_CARGO_ARGS:-})
  [[ -n "$filter" ]] && args+=("$filter")
  printf 'env-guard: cargo %s\n' "${args[*]}" >&2
  entry_before="$(snapshot)"
  rc=0
  poisoned_env cargo "${args[@]}" >"$scratch/run-$package-$target.log" 2>&1 || rc=$?
  # Nextest exits 4 when the selection does not match any tests.
  if [[ "$rc" -ne 0 && "$rc" -ne 4 ]]; then
    printf 'env-guard: FAIL: cargo for %s (%s) exited %s (log kept with ENV_GUARD_KEEP=1)\n' "$package" "$target" "$rc" >&2
    # Nextest names each failing test on a `FAIL [` line, with an optional
    # `TRY n` prefix for retried attempts; the names carry no fixture data.
    sed -n 's/^ *\(TRY [0-9]* \)\{0,1\}FAIL \[[^]]*\] *\(([^)]*) *\)\{0,1\}//p' "$scratch/run-$package-$target.log" |
      sort -u | head -n 50 | sed 's/^/env-guard:   failing test: /' >&2 || true
    status=1
  fi
  # Attribute a change to the selection entry that made it.
  entry_after="$(snapshot)"
  if [[ "$entry_after" != "$entry_before" ]]; then
    leaked+=("$package|$target")
    printf 'env-guard: sentinel change during %s (%s):\n' "$package" "$target" >&2
    diff <(printf '%s\n' "$entry_before" | cut -f1) <(printf '%s\n' "$entry_after" | cut -f1) |
      grep '^[<>]' | head -n 20 >&2 || true
  fi
done

after="$(snapshot)"
if [[ "$before" != "$after" ]]; then
  printf 'env-guard: FAIL: tests changed the poisoned sentinel locations\n' >&2
  status=1
fi
if [[ -e "$sentinels/hits" ]]; then
  printf 'env-guard: FAIL: an inherited hook command ran during the tests\n' >&2
  status=1
fi
[[ "$status" -eq 0 ]] && printf 'env-guard: ok\n' >&2
exit "$status"
