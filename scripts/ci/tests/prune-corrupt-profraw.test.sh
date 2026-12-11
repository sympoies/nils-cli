#!/usr/bin/env bash
set -euo pipefail

# Self-test for scripts/ci/prune-corrupt-profraw.sh.
#
# A fake llvm-profdata (selected through LLVM_PROFDATA) rejects any profile whose
# first line is CORRUPT, standing in for a truncated .profraw. Locks: unreadable
# profiles are removed and named, readable ones are kept, and the step still
# fails when no readable profile remains.

repo_root="$(git rev-parse --show-toplevel)"
script="$repo_root/scripts/ci/prune-corrupt-profraw.sh"
if [[ ! -f "$script" ]]; then
  echo "error: missing script: $script" >&2
  exit 2
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

fake="$work/llvm-profdata"
printf '%s\n' \
  '#!/usr/bin/env bash' \
  '# Usage: llvm-profdata merge -sparse -o <out> <profile>' \
  'profile="${@: -1}"' \
  'if [[ "$(head -n1 "$profile")" == CORRUPT ]]; then' \
  '  echo "warning: $profile: invalid instrumentation profile data (file header is corrupt)" >&2' \
  '  echo "error: no profile can be merged" >&2' \
  '  exit 1' \
  'fi' \
  ': >"$4"' >"$fake"
chmod +x "$fake"

fail() {
  echo "assertion failed: $*" >&2
  exit 1
}

# Case 1: one corrupt among readable profiles -> dropped, named, exit 0.
dir="$work/mixed"
mkdir -p "$dir/nested"
echo GOOD >"$dir/good-1.profraw"
echo GOOD >"$dir/nested/good-2.profraw"
echo CORRUPT >"$dir/bad.profraw"
summary="$work/summary.md"
out="$(LLVM_PROFDATA="$fake" GITHUB_STEP_SUMMARY="$summary" bash "$script" "$dir" 2>&1)" ||
  fail "mixed set must succeed: $out"
[[ ! -e "$dir/bad.profraw" ]] || fail "corrupt profile was not removed"
[[ -e "$dir/good-1.profraw" && -e "$dir/nested/good-2.profraw" ]] || fail "readable profile was removed"
[[ "$out" == *"$dir/bad.profraw"* ]] || fail "job log must name the dropped file: $out"
grep -q "$dir/bad.profraw" "$summary" || fail "gate summary must name the dropped file"
echo "ok: corrupt profile dropped and reported, readable kept"

# Case 2: all readable -> nothing dropped, exit 0.
dir="$work/clean"
mkdir -p "$dir"
echo GOOD >"$dir/a.profraw"
LLVM_PROFDATA="$fake" bash "$script" "$dir" >/dev/null 2>&1 || fail "clean set must succeed"
echo "ok: clean set untouched"

# Case 3: nothing readable remains -> fail.
dir="$work/allbad"
mkdir -p "$dir"
echo CORRUPT >"$dir/only.profraw"
if LLVM_PROFDATA="$fake" bash "$script" "$dir" >/dev/null 2>&1; then
  fail "must fail when zero readable profiles remain"
fi
echo "ok: fails when zero profiles remain"

# Case 4: empty directory -> fail.
mkdir -p "$work/empty"
if LLVM_PROFDATA="$fake" bash "$script" "$work/empty" >/dev/null 2>&1; then
  fail "must fail when no profiles exist"
fi
echo "ok: fails when no profiles exist"
