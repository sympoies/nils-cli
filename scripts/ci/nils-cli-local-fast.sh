#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage:
  scripts/ci/nils-cli-local-fast.sh [--base <ref>] [--plan-only] [--changed-file <path>]...

Description:
  Fast local validation for day-to-day development.
  - Detects changed files against a merge-base with <ref> plus staged,
    unstaged, and untracked files.
  - Runs docs-only checks for documentation-only changes.
  - Runs the docs-hygiene audit for every non-empty change set (it scans
    runtime surfaces such as crates/**/*.rs, not just doc paths), mirroring the
    unconditional CI run so a code-only diff that trips a hygiene guardrail
    fails here too.
  - Runs third-party artifact audit when Cargo manifests, Cargo.lock, the
    generator scripts, or the generated third-party artifact files change.
  - Builds, lints, and tests changed non-shared packages and their transitive
    workspace reverse dependencies (including dev/build dependencies).
  - Also builds the binaries of other workspace packages that those packages'
    tests resolve, so no test runs a missing or stale sibling binary.
  - Escalates to a workspace Rust gate for shared crates or workspace-level
    files, manifests, toolchain/configuration files, and build scripts.

Options:
  --base <ref>            Diff base for committed changes.
                          Default: NILS_CLI_LOCAL_FAST_BASE or origin/main.
  --plan-only             Print the detected validation plan and do not run it.
  --changed-file <path>   Override changed-file detection. Repeatable.
                          Intended for regression tests and explicit scopes.
  -h, --help              Show this help.

Environment:
  NILS_CLI_LOCAL_FAST_BASE
    Default base ref when --base is not supplied.
  NILS_CLI_TEST_RUNNER
    auto, nextest, cargo, or cargo-test. Default: auto. Workspace and
    agent-session lanes require nextest.
USAGE
}

# Mirror the entrypoint's rustup PATH resolution so a direct invocation from a
# non-interactive shell sees the same toolchain. See the note in
# scripts/ci/nils-cli-checks-entrypoint.sh.
if ! command -v cargo >/dev/null 2>&1 && [[ -x "${CARGO_HOME:-$HOME/.cargo}/bin/cargo" ]]; then
  PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
  export PATH
fi

original_args=("$@")
base="${NILS_CLI_LOCAL_FAST_BASE:-origin/main}"
plan_only=0
declare -a forced_changed_files=()

while [[ $# -gt 0 ]]; do
  case "${1:-}" in
    --base)
      if [[ $# -lt 2 ]]; then
        echo "error: --base requires a value" >&2
        exit 2
      fi
      base="${2:-}"
      shift 2
      ;;
    --base=*)
      base="${1#--base=}"
      shift
      ;;
    --plan-only)
      plan_only=1
      shift
      ;;
    --changed-file)
      if [[ $# -lt 2 ]]; then
        echo "error: --changed-file requires a value" >&2
        exit 2
      fi
      forced_changed_files+=("${2:-}")
      shift 2
      ;;
    --changed-file=*)
      forced_changed_files+=("${1#--changed-file=}")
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

require_cmd() {
  local cmd="$1"
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "error: missing required tool on PATH: $cmd" >&2
    exit 2
  fi
}

require_cmd git
require_cmd python3

repo_root="$(git rev-parse --show-toplevel 2>/dev/null || true)"
if [[ -z "$repo_root" || ! -d "$repo_root" ]]; then
  echo "error: must run inside a git work tree" >&2
  exit 2
fi
cd "$repo_root"

source "$repo_root/scripts/ci/test-env.sh"

# Both the server and every client must use the same short socket path.
export SCCACHE_SERVER_UDS="${SCCACHE_SERVER_UDS:-/tmp/nils-cli-sccache-$UID/server.sock}"

run() {
  local -a cmd=( "$@" )
  if [[ -n "${NILS_CLI_GATE_PROGRESS:-}" ]]; then
    local lane="${1##*/}"
    case "$lane" in
      cargo) lane="$2" ;;
      bash|python3) lane="${2##*/}" ;;
    esac
    printf 'lane %s\n' "$lane" 2>/dev/null > "$NILS_CLI_GATE_PROGRESS" || true
  fi
  case "${1##*/}:${2:-}" in
    cargo:*|python3:*/gate-reports.py|bash:scripts/ci/tempdir-leak-probe.sh)
      bash "$repo_root/scripts/ci/sccache-warmup.sh"
      ;;
  esac
  echo "+ ${cmd[*]}"
  if "${cmd[@]}"; then
    return 0
  else
    local code=$?
    echo "error: local-fast check failed (exit $code): ${cmd[*]}" >&2
    exit 1
  fi
}

collect_changed_files() {
  if [[ "${#forced_changed_files[@]}" -gt 0 ]]; then
    printf '%s\n' "${forced_changed_files[@]}" | sed '/^$/d' | sort -u
    return 0
  fi

  if ! git rev-parse --verify "${base}^{commit}" >/dev/null 2>&1; then
    echo "error: base ref does not resolve to a commit: $base" >&2
    exit 2
  fi

  local merge_base
  merge_base="$(git merge-base HEAD "$base")"
  {
    git diff --name-only --diff-filter=ACDMRT "$merge_base"...HEAD
    git diff --name-only --diff-filter=ACDMRT
    git diff --name-only --cached --diff-filter=ACDMRT
    git ls-files --others --exclude-standard
  } | sed '/^$/d' | sort -u
}

# Consume the plan once across the admission re-exec. Keep it private to this
# handoff, and do not pass it to audits or Cargo children.
if [[ "${NILS_CLI_GATE_ACTIVE:-0}" == "1" && -n "${NILS_CLI_LOCAL_FAST_PLAN:-}" ]]; then
  plan="$NILS_CLI_LOCAL_FAST_PLAN"
  unset NILS_CLI_LOCAL_FAST_PLAN
else
  unset NILS_CLI_LOCAL_FAST_PLAN
  changed_input="$(collect_changed_files)"
  # Assignment values do not word-split. Leave this substitution unquoted:
  # Bash 3.2 misparses quotes in the embedded heredoc inside a quoted $(...).
  plan=$(python3 - "$repo_root" "$changed_input" <<'PY'
import json
import pathlib
import shutil
import subprocess
import sys

repo = pathlib.Path(sys.argv[1])
changed = [
    line.strip()
    for line in sys.argv[2].splitlines()
    if line.strip()
]

# is_doc_path / affects_third_party_artifacts live in scripts/ci/lib so the CI
# docs-only gate (scripts/ci/detect-docs-only.sh) shares one definition.
sys.path.insert(0, str(repo / "scripts" / "ci" / "lib"))
from doc_classify import affects_third_party_artifacts, is_doc_path
from sibling_bins import sibling_packages


def emit(key, value):
    print(f"{key}\t{value}")


if not changed:
    emit("mode", "none")
    emit("docs_checks", "0")
    emit("docs_hygiene", "0")
    emit("changed_count", "0")
    sys.exit(0)

third_party_artifacts = any(affects_third_party_artifacts(path) for path in changed)

if all(is_doc_path(path) for path in changed) and not third_party_artifacts:
    emit("mode", "docs-only")
    emit("docs_checks", "1")
    # docs-hygiene runs as part of the docs-only battery on this lane.
    emit("docs_hygiene", "1")
    emit("third_party_artifacts", "0")
    emit("changed_count", str(len(changed)))
    for path in changed:
        emit("changed", path)
    sys.exit(0)

if shutil.which("cargo") is None:
    print("error: cargo is required for non-document local-fast planning", file=sys.stderr)
    sys.exit(2)

try:
    subprocess.run(["bash", str(repo / "scripts/ci/sccache-warmup.sh")], cwd=repo, check=True)
    metadata_result = subprocess.run(
        ["cargo", "metadata", "--offline", "--locked", "--all-features", "--format-version", "1"],
        cwd=repo,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=True,
    )
    metadata = json.loads(metadata_result.stdout)
except (subprocess.CalledProcessError, OSError, json.JSONDecodeError) as error:
    if isinstance(error, subprocess.CalledProcessError):
        status = str(error.returncode)
    elif isinstance(error, json.JSONDecodeError):
        status = "0; invalid JSON output"
    else:
        status = "unavailable; command could not start"
    print(
        "error: cargo metadata --offline --locked --all-features failed "
        f"(exit status {status}); check for a cold registry cache or a lockfile "
        "behind a manifest edit; try cargo fetch",
        file=sys.stderr,
    )
    sys.exit(1)
if metadata_result.stderr:
    sys.stderr.write(metadata_result.stderr)

crate_roots = []
package_has_doctests = {}
workspace_members = set(metadata["workspace_members"])
resolved_packages = {package["id"]: package for package in metadata["packages"]}
workspace_packages = {
    package["id"]: package
    for package in metadata["packages"]
    if package["id"] in workspace_members
}
build_scripts = set()
for package in workspace_packages.values():
    manifest = pathlib.Path(package["manifest_path"])
    root = manifest.parent.relative_to(repo).as_posix()
    has_doctests = any(target.get("doctest") for target in package.get("targets", []))
    crate_roots.append((root, package["name"]))
    package_has_doctests[package["name"]] = has_doctests
    for target in package.get("targets", []):
        if "custom-build" in target.get("kind", []):
            build_scripts.add(pathlib.Path(target["src_path"]).relative_to(repo).as_posix())
crate_roots.sort(key=lambda item: len(item[0]), reverse=True)

# Resolve by package ID, not the dependency's possibly renamed import name.
# Metadata is unfiltered by target and includes all features and dependency
# kinds, so optional, platform-specific, dev and build consumers participate.
reverse_dependencies = {package_id: set() for package_id in resolved_packages}
for node in metadata["resolve"]["nodes"]:
    for dependency in node["deps"]:
        reverse_dependencies[dependency["pkg"]].add(node["id"])

shared_packages = {"nils-common", "nils-term", "nils-test-support", "nils-scrub"}


def package_for_path(path):
    for root, name in crate_roots:
        if path == root or path.startswith(root + "/"):
            return root, name
    return None


packages = set()
package_reasons = {}
workspace_reasons = []
shell_files = []
docs_checks = False

for path in changed:
    if path.endswith(".sh") and (repo / path).is_file():
        shell_files.append(path)

    if path in {"THIRD_PARTY_LICENSES.md", "THIRD_PARTY_NOTICES.md"}:
        workspace_reasons.append(f"third-party artifact output changed: {path}")

    if pathlib.PurePosixPath(path).name in {"Cargo.toml", "Cargo.lock"}:
        workspace_reasons.append(f"workspace manifest changed: {path}")
        continue
    if (pathlib.PurePosixPath(path).name in {"rust-toolchain", "rust-toolchain.toml", "build.rs"}
            or ".cargo" in pathlib.PurePosixPath(path).parts or path in build_scripts):
        workspace_reasons.append(f"build configuration or script changed: {path}")
        continue

    if is_doc_path(path):
        docs_checks = True
        continue

    package = package_for_path(path)
    if package is not None:
        _root, package_name = package
        if package_name in shared_packages:
            workspace_reasons.append(f"shared package changed: {package_name}")
        else:
            packages.add(package_name)
            package_reasons.setdefault(package_name, set()).add(f"changed path: {path}")
        continue

    if path.startswith((".agents/", ".github/", ".cargo/", ".config/", "scripts/", "tests/", "completions/")):
        workspace_reasons.append(f"workspace-level path changed: {path}")
    else:
        workspace_reasons.append(f"unclassified workspace path changed: {path}")

# Reverse dependencies reach one fixed point: a newly selected consumer's own
# consumers must also run.
workspace_ids = {package["name"]: package_id for package_id, package in workspace_packages.items()}
selected_ids = {workspace_ids[name] for name in packages}
pending = sorted(selected_ids)
while pending:
    source_id = pending.pop(0)
    source = resolved_packages[source_id]["name"]
    additions = [(package_id, f"reverse dependency of {source}")
                 for package_id in sorted(reverse_dependencies[source_id])]
    for package_id, reason in additions:
        # Traverse external intermediaries, but build/lint/test workspace
        # members only. Filtering before traversal would truncate that closure.
        if package_id in workspace_members:
            name = workspace_packages[package_id]["name"]
            package_reasons.setdefault(name, set()).add(reason)
            packages.add(name)
        if package_id not in selected_ids:
            selected_ids.add(package_id)
            pending.append(package_id)

if not changed:
    mode = "none"
elif workspace_reasons:
    mode = "workspace"
elif packages:
    mode = "packages"
elif docs_checks:
    mode = "docs-only"
else:
    mode = "workspace"
    workspace_reasons.append("fallback workspace mode")

# Tests resolve other packages' binaries from target/<profile>, which a
# package-scoped run builds only for the selected packages.
siblings = sibling_packages(workspace_packages.values(), packages) if mode == "packages" else {}

emit("mode", mode)
emit("docs_checks", "1" if docs_checks else "0")
# docs-hygiene-audit scans runtime surfaces (crates/**/*.rs and specific source
# files), not just doc paths, and CI runs it unconditionally for every
# non-docs-only change. Signal it for every non-empty change set so a Rust-only
# diff that trips a docs-hygiene guardrail fails local-fast, not just full CI.
emit("docs_hygiene", "0" if mode == "none" else "1")
emit("third_party_artifacts", "1" if third_party_artifacts else "0")
emit("changed_count", str(len(changed)))
for path in changed:
    emit("changed", path)
for package_name in sorted(packages):
    emit("package", package_name)
    for reason in sorted(package_reasons[package_name]):
        emit("package_reason", f"{package_name}: {reason}")
for package_name in sorted(siblings):
    emit("sibling", package_name)
    for reason in sorted(siblings[package_name]):
        emit("sibling_reason", f"{package_name}: {reason}")
for package_name in sorted(packages):
    if package_has_doctests.get(package_name, False):
        emit("package_doctest", package_name)
for reason in sorted(set(workspace_reasons)):
    emit("reason", reason)
for shell_file in sorted(set(shell_files)):
    emit("shell", shell_file)
PY
)
fi

mode=""
docs_checks=0
docs_hygiene=0
third_party_artifacts=0
changed_count=0
declare -a packages=()
declare -a package_reasons=()
declare -a package_doctests=()
declare -a siblings=()
declare -a sibling_reasons=()
declare -a reasons=()
declare -a changed_files=()
declare -a shell_files=()

while IFS=$'\t' read -r key value; do
  case "$key" in
    mode) mode="$value" ;;
    docs_checks) docs_checks="$value" ;;
    docs_hygiene) docs_hygiene="$value" ;;
    third_party_artifacts) third_party_artifacts="$value" ;;
    changed_count) changed_count="$value" ;;
    package) packages+=("$value") ;;
    package_reason) package_reasons+=("$value") ;;
    package_doctest) package_doctests+=("$value") ;;
    sibling) siblings+=("$value") ;;
    sibling_reason) sibling_reasons+=("$value") ;;
    reason) reasons+=("$value") ;;
    changed) changed_files+=("$value") ;;
    shell) shell_files+=("$value") ;;
  esac
done <<<"$plan"

if [[ -z "$mode" ]]; then
  echo "error: local-fast planner did not emit a mode" >&2
  exit 1
fi

# Bash 3.2 treats expansion of an empty array as unbound under set -u.
print_plan() {
  echo "LOCAL_FAST_MODE=$mode"
  echo "LOCAL_FAST_BASE=$base"
  echo "LOCAL_FAST_DOCS_CHECKS=$docs_checks"
  echo "LOCAL_FAST_DOCS_HYGIENE=$docs_hygiene"
  echo "LOCAL_FAST_THIRD_PARTY_ARTIFACTS=$third_party_artifacts"
  echo "LOCAL_FAST_CHANGED_COUNT=$changed_count"
  for path in ${changed_files[@]+"${changed_files[@]}"}; do
    echo "LOCAL_FAST_CHANGED=$path"
  done
  for package in ${packages[@]+"${packages[@]}"}; do
    echo "LOCAL_FAST_PACKAGE=$package"
  done
  for reason in ${package_reasons[@]+"${package_reasons[@]}"}; do
    echo "LOCAL_FAST_PACKAGE_REASON=$reason"
  done
  for package in ${package_doctests[@]+"${package_doctests[@]}"}; do
    echo "LOCAL_FAST_PACKAGE_DOCTEST=$package"
  done
  for package in ${siblings[@]+"${siblings[@]}"}; do
    echo "LOCAL_FAST_SIBLING_PACKAGE=$package"
  done
  for reason in ${sibling_reasons[@]+"${sibling_reasons[@]}"}; do
    echo "LOCAL_FAST_SIBLING_REASON=$reason"
  done
  for reason in ${reasons[@]+"${reasons[@]}"}; do
    echo "LOCAL_FAST_REASON=$reason"
  done
  for shell_file in ${shell_files[@]+"${shell_files[@]}"}; do
    echo "LOCAL_FAST_SHELL=$shell_file"
  done
}

# Decide noncode modes before admission, and reuse this exact plan in the
# admitted worker. Planning uses no temporary directory or EXIT trap.
if [[ "$plan_only" -eq 0 && "${NILS_CLI_GATE_ACTIVE:-0}" != "1" &&
      ( "$mode" == "packages" || "$mode" == "workspace" ) ]]; then
  NILS_CLI_LOCAL_FAST_PLAN="$plan" exec python3 "$repo_root/scripts/ci/gate-resources.py" -- "${BASH:-bash}" "$repo_root/scripts/ci/nils-cli-local-fast.sh" ${original_args[@]+"${original_args[@]}"}
fi

print_plan

if [[ "$plan_only" -eq 1 ]]; then
  exit 0
fi

if [[ "$mode" == "packages" || "$mode" == "workspace" ]]; then
  run bash scripts/ci/sccache-warmup.sh
fi

export NILS_CLI_DEVLOG_BASE="${NILS_CLI_DEVLOG_BASE:-$base}"

bash_bin="${BASH:-}"
if [[ -z "$bash_bin" || ! -x "$bash_bin" ]]; then
  bash_bin="$(command -v bash || true)"
fi
if [[ -z "$bash_bin" || ! -x "$bash_bin" ]]; then
  echo "error: bash not found on PATH" >&2
  exit 2
fi

verify_script="./scripts/ci/nils-cli-verification.sh"
if [[ ! -f "$verify_script" ]]; then
  echo "error: missing required checks script: $verify_script" >&2
  exit 2
fi

run_docs_checks() {
  run "$bash_bin" "$verify_script" --docs-only
}

select_test_runner() {
  local requested="${NILS_CLI_TEST_RUNNER:-auto}"
  if [[ "$mode" == workspace || " ${packages[*]} " == *" nils-agent-session "* ]]; then
    case "$requested" in
      auto) requested=nextest ;;
      cargo|cargo-test)
        echo "error: workspace and agent-session test lanes require nextest" >&2
        return 2
        ;;
    esac
  fi
  case "$requested" in
    ""|auto)
      if command -v cargo-nextest >/dev/null 2>&1; then
        echo "nextest"
      else
        echo "cargo"
      fi
      ;;
    nextest)
      if ! command -v cargo-nextest >/dev/null 2>&1; then
        echo "error: NILS_CLI_TEST_RUNNER=nextest requires cargo-nextest on PATH" >&2
        exit 2
      fi
      echo "nextest"
      ;;
    cargo|cargo-test)
      echo "cargo"
      ;;
    *)
      echo "error: unsupported NILS_CLI_TEST_RUNNER value: $requested (expected auto, cargo, or nextest)" >&2
      exit 2
      ;;
  esac
}

package_has_doctest() {
  local package="$1"
  local candidate
  for candidate in ${package_doctests[@]+"${package_doctests[@]}"}; do
    if [[ "$candidate" == "$package" ]]; then
      return 0
    fi
  done
  return 1
}

run python3 scripts/ci/devlog-check.py

case "$mode" in
  none)
    echo "ok: local-fast found no changed files"
    exit 0
    ;;
  docs-only)
    run_docs_checks
    echo "ok: local-fast docs-only checks passed"
    exit 0
    ;;
  packages|workspace)
    ;;
  *)
    echo "error: unsupported local-fast mode: $mode" >&2
    exit 1
    ;;
esac

if [[ "$docs_checks" -eq 1 ]]; then
  run_docs_checks
elif [[ "$docs_hygiene" -eq 1 ]]; then
  # No doc path changed, so the full docs-only battery is not selected, but
  # docs-hygiene-audit scans runtime surfaces (crates/**/*.rs and specific
  # source files) that a code-only diff can trip. CI runs docs-hygiene
  # unconditionally for non-docs-only changes; run it standalone here to match,
  # keeping this code-only path free of the battery's extra tool requirements.
  #
  # Preflight rg at this direct caller boundary as well as inside the audit so
  # the code-only lane reports the missing prerequisite before launching it.
  require_cmd rg
  run bash scripts/ci/docs-hygiene-audit.sh --strict
  run bash scripts/ci/own-compat-audit.sh
fi

for shell_file in ${shell_files[@]+"${shell_files[@]}"}; do
  run bash -n "$shell_file"
done

# tempdir-leak-audit scans crates/ for temp-directory handles whose cleanup can
# never run (a TempDir owned by a static, `keep()`, `into_path()`,
# `mem::forget`). Any Rust change can introduce one, so run it unconditionally.
require_cmd rg
run bash scripts/ci/tempdir-leak-audit.sh
run python3 scripts/ci/assert-import-audit.py
run python3 scripts/ci/tests/assert-import-audit.test.py
run python3 scripts/ci/public-boundary-audit.py
run python3 scripts/ci/tests/public-boundary-audit.test.py
run python3 scripts/ci/toolchain-pin-audit.py
run python3 scripts/ci/tests/test-shell-portability-audit.test.py
run python3 scripts/ci/tests/fixture-isolation-audit.test.py
run python3 scripts/ci/tests/toolchain-pin-audit.test.py
run python3 scripts/ci/tests/gate-resources.test.py
run python3 scripts/ci/tests/gate-stale-slice.test.py
run python3 scripts/ci/tests/gate-effective-limits.test.py
run python3 scripts/ci/tests/gate-throttle.test.py
run python3 scripts/ci/tests/gate-reports.test.py
run python3 scripts/ci/tests/devlog-policy.test.py
run bash scripts/ci/tests/test-env.test.sh
run bash scripts/ci/tests/node-scope.test.sh
run bash scripts/ci/tests/tempdir-leak-audit.test.sh
run bash scripts/ci/tests/tempdir-leak-probe.test.sh
run bash scripts/ci/tests/sccache-warmup.test.sh
run bash scripts/ci/tests/test-env-isolation-guard.test.sh
run bash scripts/ci/tests/crates-io-status.test.sh
run bash scripts/ci/tests/own-compat-audit.test.sh

# file-size-audit ratchets Rust source sizes against a committed baseline. It
# needs no build, so it runs for every code change set, as CI does.
run bash scripts/ci/file-size-audit.sh --strict --base "$base"
run bash scripts/ci/tests/file-size-audit.test.sh

# docs-prose-audit checks every changed file set, including code-only changes.
run bash scripts/ci/docs-prose-audit.sh --strict --base "$base"
run bash scripts/ci/tests/docs-prose-audit.test.sh

if [[ "$third_party_artifacts" -eq 1 ]]; then
  run bash scripts/ci/third-party-artifacts-audit.sh --strict
fi

test_runner="$(select_test_runner)"
echo "LOCAL_FAST_TEST_RUNNER=$test_runner"

# Lanes sharing one cargo target directory can replace the executables under
# test mid-run (#2697). Record them once built; fail clearly if they change.
# A managed worktree's recorded build directory belongs to that worktree alone
# (#4354): a rewrite there is an in-gate relink (a build script rerun between
# snapshot and verify), reported per step instead of refused.
target_guard_snapshot_file="$(mktemp)"
trap 'rm -f "$target_guard_snapshot_file"' EXIT

target_guard_worktree_build_dir=''
if command -v git-cli >/dev/null 2>&1; then
  target_guard_worktree_build_dir="$(git-cli worktree go "$repo_root" --build 2>/dev/null || true)"
fi

target_guard_snapshot() {
  # shellcheck source=scripts/ci/lib/cargo-target-dir.sh
  source "$repo_root/scripts/ci/lib/cargo-target-dir.sh"
  run python3 scripts/ci/lib/target_guard.py snapshot \
    --target-dir "$(resolve_cargo_target_dir "$repo_root")" \
    --out "$target_guard_snapshot_file"
}

# Test commands run through here so a failure still reaches the guard: a product
# test that fails against a replaced binary must name the replacement, not only
# the product failure. After the first failure no further test command runs.
target_guard_test_status=0
guarded_test() {
  if [[ "$target_guard_test_status" -eq 0 ]]; then
    run_test "$@" || target_guard_test_status=$?
  fi
}

# Verify after each test step so a replacement is attributed to the step whose
# window it appeared in. A failed test exits with its own status after an
# informational guard report; otherwise the guard verdict stands.
target_guard_step_verify() {
  local step="$1"
  local -a guard=(python3 scripts/ci/lib/target_guard.py verify
    "$target_guard_snapshot_file" --step "$step")
  if [[ -n "$target_guard_worktree_build_dir" ]]; then
    guard+=(--worktree-build-dir "$target_guard_worktree_build_dir")
  fi
  if [[ "$target_guard_test_status" -ne 0 ]]; then
    "${guard[@]}" || true
    exit "$target_guard_test_status"
  fi
  run "${guard[@]}"
}

run cargo fmt --all -- --check

if [[ "$mode" == "workspace" ]]; then
  run cargo clippy --all-targets --all-features -- -D warnings
  # Build first so nothing compiles inside the probe's private TMPDIR, then run
  # the suite through the probe: it is the only detector for temp-directory
  # leaks whose cleanup *did* run (a late background write that re-creates the
  # tree, or a lock placed beside the fixture instead of inside it).
  run_test cargo nextest run --profile ci --workspace --no-run
  target_guard_snapshot
  # git-cli-test-worker.<euid> is a deliberate per-user cache of private worker
  # binaries: a fixed name, contents keyed by source digest, reused across runs
  # so concurrent readers see a stable inode. Bounded, so it is not a leak.
  guarded_test bash scripts/ci/tempdir-leak-probe.sh --allow 'git-cli-test-worker.*' \
    -- --profile ci --workspace
  target_guard_step_verify 'workspace suite (tempdir-leak probe)'
  guarded_test cargo test --workspace --doc
  target_guard_step_verify 'workspace doc tests'
  # Re-run the representative tests under a poisoned environment (every home and
  # config variable pointing at a sentinel directory) and fail if any sentinel
  # changes; see docs/specs/test-environment-isolation-policy.md.
  run bash scripts/ci/test-env-isolation-guard.sh
  echo "ok: local-fast workspace Rust gate passed"
  exit 0
fi

for package in ${packages[@]+"${packages[@]}"}; do
  run cargo clippy -p "$package" --all-targets --all-features -- -D warnings
done

# Build every selected package's binaries first, plus the sibling binaries
# their tests resolve: tests read another package's binary from
# target/<profile>, which a package-scoped test run does not build, so an
# absent or earlier-release artifact would otherwise be what they run.
declare -a package_args=()
for package in ${packages[@]+"${packages[@]}"} ${siblings[@]+"${siblings[@]}"}; do
  package_args+=(-p "$package")
done
run cargo build ${package_args[@]+"${package_args[@]}"} --bins

# Cargo resolver 2 unifies features across the -p set, so a solo build can relink
# an executable the combined build made. Build each package's test executables
# solo and snapshot them right after, so the guard covers what that package runs
# without charging it for another package's build.
for package in ${packages[@]+"${packages[@]}"}; do
  if [[ "$test_runner" == "nextest" ]]; then
    run_test cargo nextest run --profile ci -p "$package" --no-run
  else
    run cargo test -p "$package" --no-run
  fi
  target_guard_snapshot
  if [[ "$test_runner" == "nextest" ]]; then
    guarded_test cargo nextest run --profile ci -p "$package"
    target_guard_step_verify "tests ($package)"
    if package_has_doctest "$package"; then
      guarded_test cargo test -p "$package" --doc
      target_guard_step_verify "doc tests ($package)"
    fi
  else
    guarded_test cargo test -p "$package"
    target_guard_step_verify "tests ($package)"
  fi
done

echo "ok: local-fast package checks passed (${#packages[@]} package(s))"
