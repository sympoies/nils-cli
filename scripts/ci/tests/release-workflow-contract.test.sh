#!/usr/bin/env bash
set -euo pipefail

repo_root="$(git rev-parse --show-toplevel 2>/dev/null || true)"
if [[ -z "$repo_root" || ! -d "$repo_root" ]]; then
  echo "error: must run inside the nils-cli git work tree" >&2
  exit 2
fi
cd "$repo_root"

assert_contains() {
  local file="$1"
  local pattern="$2"
  local label="$3"
  if ! rg -q --fixed-strings -- "$pattern" "$file"; then
    echo "assertion failed: $label" >&2
    echo "  missing from $file: $pattern" >&2
    exit 1
  fi
  echo "ok: $label"
}

assert_not_contains() {
  local file="$1"
  local pattern="$2"
  local label="$3"
  if rg -q --fixed-strings -- "$pattern" "$file"; then
    echo "FAIL: $label" >&2
    echo "  unexpected in $file: $pattern" >&2
    exit 1
  fi
  echo "ok: $label"
}

assert_contains .github/workflows/full-validation.yml \
  'require("./.github/scripts/full-validation-gate.cjs")' \
  "release workflow requires full exact-commit validation"
assert_contains .github/workflows/release.yml "workflow_dispatch:" \
  "release workflow supports exact-tag recovery dispatch"
assert_contains .github/workflows/release.yml "RELEASE_TRIGGERING_ACTOR" \
  "release reruns bind the triggering identity"
assert_contains .github/workflows/release.yml \
  'bash .github/scripts/validate-release-invocation.sh' \
  "release recovery uses the tested invocation validator"

# A partial rerun can reuse verify_ci. Each publisher must run its own copy
# of the authorization step immediately after checkout, before any writes.
python3 - <<'PY'
from pathlib import Path
import re
import shlex

def steps(workflow, job):
    text = Path(f".github/workflows/{workflow}.yml").read_text()
    body = re.split(r"^  \w+:$", text.split(f"\n  {job}:\n", 1)[1], maxsplit=1, flags=re.M)[0]
    return [s.strip() for s in body.split("\n      - ")[1:]]

for job in ("release", "publish_crates", "dispatch_homebrew_tap"):
    publisher = steps("release", job)
    assert publisher[1:2] == ["*authorize_release"], f"{job} must authorize the current attempt immediately after checkout"
    checkout = publisher[0]
    assert "uses: actions/checkout@" in checkout and 'ref: ${{ github.sha }}' in checkout, job
    assert "persist-credentials: false" in checkout, job

gate = steps("release", "verify_ci")[1]
assert gate.startswith("&authorize_release\n")
fold = steps("devlog-fold", "fold")[1]
assert "if:" not in gate
assert fold.splitlines()[1].strip() == "if: github.ref_type == 'tag'"
for guard in (gate, fold):
    config, command = guard.split("run: |", 1)
    assert "continue-on-error:" not in config
    env = [line.strip() for line in config.split("env:\n", 1)[1].splitlines()]
    assert 'RELEASE_ACTOR: ${{ github.actor }}' in env
    assert 'RELEASE_EVENT: ${{ github.event_name }}' in env
    assert 'RELEASE_TRIGGERING_ACTOR: ${{ github.triggering_actor }}' in env
    assert 'RELEASE_RUN_ATTEMPT: ${{ github.run_attempt }}' in env
    assert shlex.split(command.replace("\\\n", "")) == [
        "bash", ".github/scripts/validate-release-invocation.sh", "${RELEASE_EVENT}",
        "${RELEASE_ACTOR}", "${RELEASE_TRIGGERING_ACTOR}", "${RELEASE_RUN_ATTEMPT}", "${GITHUB_REF}",
    ]
PY

assert_contains .github/workflows/release.yml 'name: Verify published release notes' \
  "release publication verifies the published notes"

assert_contains .github/workflows/release.yml 'releaseId: Number(process.env.RELEASE_ID)' \
  "release verification reads the published release id"
assert_not_contains .github/workflows/release.yml 'generate_release_notes: true' \
  "release body uses curated notes without generated replacement"

release_job="$(awk '/^  release:$/ { inside = 1; next } inside && /^  [a-z_]+:$/ { exit } inside { print }' .github/workflows/release.yml)"
verify_step="$(printf '%s\n' "$release_job" | awk '/^      - name: Verify published release notes$/ { inside = 1; next } inside && /^      - name:/ { exit } inside { print }')"
assert_contains <(printf '%s\n' "$verify_step") 'RELEASE_ID: ${{ steps.publish.outputs.id }}' \
  "verification is bound to the published release"
assert_contains <(printf '%s\n' "$verify_step") "require('./.github/scripts/verify-release-notes.cjs')" \
  "verification imports the read-back helper"
assert_not_contains <(printf '%s\n' "$verify_step") 'if:' \
  "verification is not conditional"
assert_not_contains <(printf '%s\n' "$verify_step") 'continue-on-error:' \
  "verification failures cannot be ignored"
assert_contains <(printf '%s\n' "$verify_step") 'await verifyReleaseNotes({ github, context, releaseId: Number(process.env.RELEASE_ID) });' \
  "verification invokes the helper using the published id"
assert_contains <(printf '%s\n' "$verify_step") 'uses: actions/github-script@v9' \
  "verification executes the script"
if [[ "$release_job" != *'id: publish'*'name: Verify published release notes'* ]]; then
  echo "FAIL: verification must follow publication in the release job" >&2
  exit 1
fi

# Exercise preparation against synthetic release notes without touching a release.
notes_fixture="$(mktemp -d)"
trap 'rm -rf "$notes_fixture"' EXIT
mkdir -p "$notes_fixture/docs/releases"
# Test the API read-back with synthetic notes and release responses.
printf '# Curated release\n\n## Upgrade notes\nNone.\n' > "$notes_fixture/docs/releases/v9.8.7.md"
(cd "$notes_fixture" && node - "$repo_root/.github/scripts/verify-release-notes.cjs" <<'NODE'
const assert = require('node:assert/strict');
const { verifyReleaseNotes } = require(process.argv[2]);
const context = { ref: 'refs/tags/v9.8.7', repo: { owner: 'example', repo: 'example' } };
let body = '# Curated release   \n\n## Upgrade notes\nNone.';
let writes = 0;
let repairWorks = true;
const github = { rest: { repos: {
  getRelease: async (args) => {
    assert.deepEqual(args, { owner: 'example', repo: 'example', release_id: 42 });
    return { data: { body } };
  },
  updateRelease: async (args) => {
    writes++;
    assert.deepEqual(args, { owner: 'example', repo: 'example', release_id: 42, body: '# Curated release\n\n## Upgrade notes\nNone.\n' });
    if (repairWorks) body = args.body;
  },
} } };
(async () => {
  await verifyReleaseNotes({ github, context, releaseId: 42 });
  assert.equal(writes, 0);
  body = '## What changed';
  await verifyReleaseNotes({ github, context, releaseId: 42 });
  assert.equal(writes, 1);
  body = null;
  repairWorks = false;
  await assert.rejects(verifyReleaseNotes({ github, context, releaseId: 42 }), /missing curated heading/);
  assert.equal(writes, 2);
  require('node:fs').writeFileSync('docs/releases/v9.8.7.md', 'No heading');
  await assert.rejects(verifyReleaseNotes({ github, context, releaseId: 42 }), /no heading/);
})().catch((error) => { console.error(error); process.exitCode = 1; });
NODE
)
printf '' > "$notes_fixture/docs/releases/v9.8.7.md"
notes_validator="$repo_root/scripts/ci/validate-release-notes.sh"
assert_notes_rejected() {
  local output
  if output="$(cd "$notes_fixture" && bash "$notes_validator" 9.8.7 2>&1)"; then
    echo "FAIL: invalid release notes accepted" >&2
    exit 1
  fi
  [[ "$output" == *"docs/releases/v9.8.7.md"* && "$output" == *"## Upgrade notes"* ]] || {
    echo "FAIL: refusal must identify the expected path and section: $output" >&2
    exit 1
  }
}
assert_notes_rejected
printf '# Release\n' > "$notes_fixture/docs/releases/v9.8.7.md"
assert_notes_rejected
printf '## Upgrade notes\n' > "$notes_fixture/docs/releases/v9.8.7.md"
assert_notes_rejected
printf '## Upgrade notes\n\n   \n## Fixes\nDetails\n' > "$notes_fixture/docs/releases/v9.8.7.md"
assert_notes_rejected
printf '## Upgrade notes\n\nNone.\n' > "$notes_fixture/docs/releases/v9.8.7.md"
(cd "$notes_fixture" && bash "$notes_validator" 9.8.7)
assert_contains .github/workflows/prepare-private-release.yml 'bash scripts/ci/validate-release-notes.sh "$VERSION"' \
  "preparation validates the versioned notes"
assert_contains .github/workflows/release.yml 'bash scripts/ci/validate-release-notes.sh "${GITHUB_REF_NAME#v}"' \
  "publication validates the tagged notes"
assert_contains .github/workflows/release.yml 'body_path: docs/releases/${{ github.ref_name }}.md' \
  "publication uses curated notes from the release tag"

validator=.github/scripts/validate-release-invocation.sh
bash "$validator" push graysurf graysurf 1 refs/tags/v1.22.10
bash "$validator" workflow_dispatch xsin4880 xsin4880 1 refs/tags/v1.22.10
bash "$validator" workflow_dispatch 'dobi-bot[bot]' 'dobi-bot[bot]' 1 refs/tags/v1.22.10
bash "$validator" push graysurf xsin4880 2 refs/tags/v1.22.10
assert_invocation_rejected() {
  local output
  if output="$(bash "$validator" "$@" 2>&1)"; then
    echo "FAIL: release invocation validator accepted: $*" >&2
    exit 1
  fi
  if [[ "$4" == 2 && ( "$output" != *"$3"* || "$output" != *"a trusted broker identity must start the rerun"* ) ]]; then
    echo "FAIL: rerun refusal must identify the rejected actor and explain recovery: $output" >&2
    exit 1
  fi
}
assert_invocation_rejected workflow_dispatch xsin4880 untrusted-writer 2 refs/tags/v1.22.10
assert_invocation_rejected workflow_dispatch untrusted-writer untrusted-writer 1 refs/tags/v1.22.10
assert_invocation_rejected workflow_dispatch xsin4880 "" 1 refs/tags/v1.22.10
assert_invocation_rejected push graysurf untrusted-writer 2 refs/tags/v1.22.10
assert_invocation_rejected schedule xsin4880 xsin4880 1 refs/tags/v1.22.10
for invalid_ref in refs/heads/main refs/tags/v1.22.10-rc.1 refs/tags/1.22.10; do
  if bash "$validator" push graysurf graysurf 1 "$invalid_ref" >/dev/null 2>&1; then
    echo "FAIL: release ref validator accepted $invalid_ref" >&2
    exit 1
  fi
done
assert_contains .github/workflows/release.yml "- runs_on: ubuntu-24.04-arm" \
  "Linux ARM64 release uses the native GitHub-hosted runner"
python3 scripts/ci/tests/check-release-glibc.test.py
assert_contains .github/workflows/release.yml 'run: cargo build --release --workspace --locked --target ${{ matrix.target }}' \
  "release workflow uses the locked native cargo build"
assert_not_contains .github/workflows/release.yml "tool: cross" \
  "release workflow does not install cross"
assert_not_contains .github/workflows/release.yml "cross build" \
  "release workflow does not invoke cross"
assert_contains .github/workflows/ci.yml "cancel-in-progress: \${{ github.event_name == 'pull_request' }}" \
  "CI cancels only superseded pull request runs, never a main push run in progress"
assert_contains .github/workflows/ci.yml "'nightly-main' || github.run_id)) }}" \
  "main push runs share one group while merge-group runs never share one"
assert_contains .github/workflows/ci.yml "  merge_group:" \
  "CI runs on merge groups, so the required checks report for a required merge queue"
assert_contains .github/workflows/ci.yml '    - cron: "23 5 * * *"' \
  "CI runs the full workflow nightly"
assert_contains .github/workflows/ci.yml "  workflow_dispatch:" \
  "CI supports a manual full run"
assert_contains .github/workflows/ci.yml "if: github.event_name != 'push'" \
  "main pushes skip the full CI lanes"
assert_contains .github/workflows/ci.yml "  main_push:" \
  "main pushes retain a lightweight status workflow"
assert_contains .github/workflows/ci.yml "  nightly_report:" \
  "nightly full CI publishes a failure alert"
assert_contains .github/workflows/ci.yml "base=\"\${MERGE_GROUP_BASE_SHA}\"" \
  "CI change detection resolves a merge group's base instead of falling back to an empty push base"
assert_contains .github/workflows/ci.yml "save-if: \${{ github.ref == 'refs/heads/main' }}" \
  "CI saves the Rust cache only from main"
assert_contains .github/workflows/release.yml "save-if: false" \
  "release builds do not save tag-scoped Rust caches"
assert_contains .github/workflows/release.yml "shared-key: release-\${{ matrix.target }}" \
  "release builds restore the per-target dependency cache warmed on main"
assert_contains .github/workflows/release-cache.yml "shared-key: release-\${{ matrix.target }}" \
  "the release cache warmer saves under the key release builds restore"
assert_contains .github/workflows/release-cache.yml "save-if: \${{ github.ref == 'refs/heads/main' }}" \
  "the release cache warmer saves only from main, where tag runs can read it"
assert_contains .github/workflows/release-cache.yml "cargo build --release --workspace --locked --target \${{ matrix.target }}" \
  "the release cache warmer runs the release build command"
# rust-cache keys include the runner OS/arch and the rustc version, so a target,
# runner, or toolchain step that differs between the two workflows makes every
# release restore miss without failing anything.
release_build_signature() {
  awk '/^  [a-z0-9_]+:$/ { in_job = /^  (build|build_macos|warm):$/; next } in_job { print }' "$1" |
    rg --no-filename '^\s*(- runs_on:|target:|uses: dtolnay/rust-toolchain@|targets:|toolchain:)' |
    sed -E 's/^[[:space:]]*(- )?//' |
    awk '/^(runs_on|target):/ { print; next } { tools = tools $0 ORS } END { printf "%s", tools }'
}
if [[ "$(release_build_signature .github/workflows/release.yml)" != \
      "$(release_build_signature .github/workflows/release-cache.yml)" ]]; then
  echo "FAIL: the release cache warmer builds the same targets, runners, and toolchain as release.yml" >&2
  diff <(release_build_signature .github/workflows/release.yml) \
    <(release_build_signature .github/workflows/release-cache.yml) >&2 || true
  exit 1
fi
echo "ok: the release cache warmer builds the same targets, runners, and toolchain as release.yml"
# Pin the supported asset set independently of matrix/cache agreement: both
# workflows could otherwise reintroduce the same retired target together.
expected_targets=$'aarch64-apple-darwin\naarch64-unknown-linux-gnu\nx86_64-unknown-linux-gnu'
for workflow in .github/workflows/release.yml .github/workflows/release-cache.yml; do
  actual_targets="$(sed -nE 's/^[[:space:]]*target: ([a-z0-9_-]+)$/\1/p' "$workflow" | sort)"
  if [[ "$actual_targets" != "$expected_targets" ]]; then
    echo "FAIL: $workflow must build exactly the three supported release targets" >&2
    exit 1
  fi
done
echo "ok: release and cache matrices contain exactly the three supported targets"
assert_contains .github/workflows/release.yml 'sha256sum "${tarball}"' \
  "checksums are generated from each built target archive"
assert_contains .github/workflows/release.yml 'files: dist/**/*.tar.gz*' \
  "release publication discovers built archives and checksum sidecars"
workspace_bins="$(bash scripts/workspace-bins.sh)"
release_bins="$(bash scripts/workspace-bins.sh --release-default)"
if ! rg -qx 'cli-template' <<<"$workspace_bins" || rg -qx 'cli-template' <<<"$release_bins"; then
  echo "FAIL: cli-template must be a workspace binary but absent from the default release inventory" >&2
  exit 1
fi
echo "ok: cli-template remains a workspace binary and is omitted from the default release inventory"
# Retain the Linux PR lane's existing outputs and protected reduced checker.
# Full-validation contracts cover a different workflow and cannot replace these.
assert_contains .github/workflows/ci.yml 'release_only: ${{ steps.finalize.outputs.release_only }}' \
  "CI publishes the release-only decision"
assert_contains .github/workflows/ci.yml 'release_mode: ${{ steps.detect.outputs.release_mode }}' \
  "CI preserves the release-mode output"
assert_contains .github/workflows/ci.yml 'git show "${base}:scripts/ci/detect-release-only.sh"' \
  "release classification loads exact-base policy"
assert_not_contains .github/workflows/ci.yml 'findTrustedMainCi' \
  "the reduced release lane needs no full base-CI receipt"
assert_not_contains .github/workflows/ci.yml 'waitForTrustedMainCi' \
  "the reduced release lane never waits for a base-CI receipt"
assert_contains scripts/ci/release-only-checks.sh 'RELEASE_ONLY_DETECTOR' \
  "the reduced checker accepts a protected detector"
assert_contains scripts/ci/release-only-checks.sh '--merge-group' \
  "the protected checker understands merge-group mode"
workflow_job() {
  awk -v job="$2" '$0 == "  " job ":" { inside = 1; print; next }
    inside && /^  [a-z_]+:$/ { exit } inside { print }' "$1"
}
linux_job="$(workflow_job .github/workflows/ci.yml test_suite)"
assert_contains <(printf '%s\n' "$linux_job") \
  'git show "${{ needs.changes.outputs.base_sha }}:scripts/ci/detect-release-only.sh"' \
  "Linux reduced validation loads the exact-base detector"
assert_contains <(printf '%s\n' "$linux_job") \
  'git show "${{ needs.changes.outputs.base_sha }}:scripts/ci/release-only-checks.sh"' \
  "Linux reduced validation loads the exact-base checker"
assert_contains <(printf '%s\n' "$linux_job") 'mode_args=(--merge-group)' \
  "Linux reduced validation preserves merge-group mode"
assert_contains <(printf '%s\n' "$linux_job") 'RELEASE_ONLY_DETECTOR="${policy_dir}/detect-release-only.sh"' \
  "Linux reduced validation uses the protected detector"
assert_contains <(printf '%s\n' "$linux_job") '"${mode_args[@]}"' \
  "Linux reduced validation passes its selected mode to the checker"
assert_contains <(printf '%s\n' "$linux_job") '    timeout-minutes: 220' \
  "Linux validation keeps a 220-minute backstop that covers the queue gate wait"
assert_contains <(workflow_job .github/workflows/ci.yml test_containment) '    timeout-minutes: 25' \
  "Linux containment retains its 25-minute backstop"
assert_contains <(workflow_job .github/workflows/ci.yml cargo_deny) '    timeout-minutes: 15' \
  "dependency policy retains its 15-minute backstop"
assert_contains <(workflow_job .github/workflows/ci.yml changes) '    timeout-minutes: 60' \
  "change detection retains its 60-minute backstop"

# The shared full workflow owns the former merge/release coverage contract.
assert_contains .github/workflows/full-validation.yml 'NILS_CLI_COVERAGE_FAIL_UNDER_LINES: "85"' \
  "full release/nightly coverage retains the 85% floor"
assert_contains .github/workflows/full-validation.yml 'python3 scripts/ci/merge-lcov.py' \
  "macOS partition coverage is merged and floored once"
assert_contains .github/workflows/full-validation.yml 'NILS_CLI_NEXTEST_PARTITION: count:${{ matrix.partition }}/2' \
  "macOS tests run as two nextest partitions"
assert_contains .config/nextest.toml 'terminate-after = ' \
  "nextest terminates hung tests"
assert_contains scripts/ci/nils-cli-verification.sh \
  '--fail-under-lines "${NILS_CLI_COVERAGE_FAIL_UNDER_LINES:-85}"' \
  "the llvm-cov executor enforces the workspace floor"
assert_contains scripts/ci/nils-cli-verification.sh \
  "node scripts/ci/tests/release-ci-gate.test.cjs" \
  "release gate unit tests are in the required suite"
assert_contains docs/runbooks/workspace-maintenance-reference.md \
  "bash scripts/ci/tests/detect-release-only.test.sh" \
  "workspace maintenance reference lists the release classifier tests"
assert_contains docs/specs/workspace-ci-entrypoint-inventory-v1.md \
  "release_candidate" \
  "CI inventory records the semantic release candidate output"
assert_contains docs/specs/workspace-ci-entrypoint-inventory-v1.md \
  "release_only=true" \
  "CI inventory records the trusted reduced-lane decision"
assert_contains docs/specs/workspace-ci-entrypoint-inventory-v1.md \
  ".github/scripts/release-validation-reuse.cjs" \
  "CI inventory owns the release validation reuse module"
assert_contains docs/specs/workspace-ci-entrypoint-inventory-v1.md \
  "scripts/ci/detect-release-only.sh" \
  "CI inventory owns the semantic release detector"
assert_contains docs/specs/workspace-ci-entrypoint-inventory-v1.md \
  "scripts/ci/release-only-checks.sh" \
  "CI inventory owns the reduced release checker"
assert_contains docs/runbooks/workspace-maintenance-reference.md \
  "--prepare-only" \
  "release runbook documents the internal producer contract mode"
assert_contains docs/runbooks/workspace-maintenance-reference.md \
  "falls back to full PR CI" \
  "release runbook documents the fail-closed full-CI fallback"
assert_contains docs/runbooks/workspace-maintenance-reference.md \
  "cargo update --workspace" \
  "release runbook documents the implemented lockfile refresh command"

# The bump helper is preparation-only: the release broker owns tagging,
# publishing, the tap, and fleet convergence, so the helper may not carry
# a path that can reach a remote or a release.
for prepare_only_file in \
  scripts/ci/prepare-release-bump.sh; do
  # README tag-example patterns legitimately mention `git tag -a v` and
  # `git push origin v`, so match the mutating invocations, not the words.
  for forbidden in 'tag -a "$tag"' 'git push -u' 'git push origin HEAD' 'push origin "$tag"' 'forge-cli' 'homebrew' 'brew ' 'gh run' 'gh api' \
    'wait_for_release_run' 'run_tap_stage' 'read_tap_formula_version' \
    'record_release_review_genesis'; do
    if grep -Fq -- "$forbidden" "$prepare_only_file"; then
      echo "FAIL: $prepare_only_file must stay preparation-only, found: $forbidden" >&2
      exit 1
    fi
  done
done
echo "ok: release bump script is preparation-only"

if [[ -e .github/scripts/release-ci-gate.cjs ]]; then
  echo "FAIL: unused release CI gate must be removed" >&2
  exit 1
fi

echo
echo "PASS: release-workflow-contract.test.sh"

for workflow in .github/workflows/release.yml .github/workflows/publish-crates.yml; do
  assert_contains "$workflow" 'group: crates-io-publication' "publication jobs share a concurrency group"
  assert_contains "$workflow" 'cancel-in-progress: false' "publication jobs do not cancel in-progress publication"
done
