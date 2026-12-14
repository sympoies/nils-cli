## 2026-12-14 - ci: retry macOS set-up failures with allowlisted provider errors
<!-- devlog-id: 2026-12-14-issue-4020-retry-macos-setup-failure -->

### Result

- The merge-group retry planner now schedules one same-run retry for a required
  macOS job that failed in Set up job with an allowlisted provider set-up
  error, in addition to unacquired capacity misses. A set-up failure qualifies
  only when the job sits on the exact event commit, the set-up step is the only
  failed step, no user step ran, and a failure annotation full-matches an
  allowlisted provider error (frozen anchored full-message patterns, currently
  the action-manifest load failure from a corrupt download; never a substring
  match). The run summary names the matched set-up error so it can be told from
  a capacity miss, and a second set-up failure reports set-up error, retries
  exhausted. Unknown annotations, user-step failures, mixed runs, wrong-commit
  evidence, and an exhausted retry still fail the gate.

### Why / context

- Merge group run 45405365649 dropped a queue entry because
  test_macos_partition (2/2) acquired a runner but failed in Set up job when
  the Swatinem/rust-cache/v2 action manifest downloaded corrupt. The capacity
  retry from #3982 only covers unacquired cancellations, so this provider-side
  download failure was treated as a real failure. Follow-up to #3982.

### Evidence

- node scripts/ci/tests/macos-runner-capacity.test.cjs (16/16 pass; the four
  new behaviors were recorded red before the fix via a behavior-change
  test-first-evidence record); bash scripts/ci/nils-cli-checks-entrypoint.sh
  --local-fast as the PR gate.

### Links

- <https://github.com/sympoies/nils-cli/issues/4020>
