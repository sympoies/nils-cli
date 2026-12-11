#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage:
  scripts/ci/prune-corrupt-profraw.sh <profile-dir>

Removes every .profraw under <profile-dir> that llvm-profdata cannot read, so one
truncated profile does not discard an otherwise green instrumented test run.
Each removed file is named in the job log, as a GitHub warning annotation, and in
$GITHUB_STEP_SUMMARY when set. Exits non-zero when no readable profile remains.

Environment:
  LLVM_PROFDATA  llvm-profdata binary (default: the active toolchain's
                 llvm-tools copy, as cargo-llvm-cov resolves it).
USAGE
}

if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
  usage
  exit 0
fi
if [[ $# -ne 1 || ! -d "$1" ]]; then
  usage >&2
  exit 2
fi
profile_dir="$1"

profdata="${LLVM_PROFDATA:-}"
if [[ -z "$profdata" ]]; then
  sysroot="$(rustc --print sysroot)"
  for candidate in "$sysroot"/lib/rustlib/*/bin/llvm-profdata; do
    if [[ -x "$candidate" ]]; then
      profdata="$candidate"
      break
    fi
  done
fi
if [[ -z "$profdata" ]]; then
  echo "error: llvm-profdata not found (install the llvm-tools component or set LLVM_PROFDATA)" >&2
  exit 2
fi

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

kept=0
dropped=()
while IFS= read -r -d '' profile; do
  # Merging one profile is the same read the final report performs.
  if "$profdata" merge -sparse -o "$scratch/probe.profdata" "$profile" >/dev/null 2>&1; then
    kept=$((kept + 1))
  else
    dropped+=("$profile")
    rm -f -- "$profile"
  fi
done < <(find "$profile_dir" -type f -name '*.profraw' -print0)

for profile in ${dropped[@]+"${dropped[@]}"}; do
  echo "warning: dropped unreadable coverage profile: $profile"
  echo "::warning::dropped unreadable coverage profile: $profile"
done
if [[ ${#dropped[@]} -gt 0 && -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
  {
    echo "### Dropped unreadable coverage profiles"
    echo
    for profile in "${dropped[@]}"; do
      echo "- \`$profile\`"
    done
  } >>"$GITHUB_STEP_SUMMARY"
fi

if [[ "$kept" -eq 0 ]]; then
  echo "error: no readable .profraw remains under $profile_dir (dropped ${#dropped[@]})" >&2
  exit 1
fi
echo "ok: $kept readable profile(s) kept, ${#dropped[@]} dropped"
