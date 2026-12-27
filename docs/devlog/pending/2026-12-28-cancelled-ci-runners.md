## 2026-12-28 - ci: cancelled runs release their runners
<!-- devlog-id: 2026-12-28-cancelled-ci-runners -->

### Result

- The required `test` check uses `!cancelled()` instead of `always()`. On a
  run cancellation the server re-evaluates the job condition and ends it as
  cancelled, which blocks merging (only success, neutral and skipped pass),
  while a failed `changes` is not a cancellation, so the job still runs and
  fails through the "Require change detection" step. A cancelled run no
  longer starts or keeps a `test` copy on a runner.
- The `full_validation` caller, `nightly_report`, `macos_check` and `gate`
  use `!cancelled()` instead of `always()`; failure paths, retry plans and the
  final gate decide as before, and only a cancelled run skips them.

### Why / context

- A cancelled merge-group run kept its `always()` jobs running or started them
  after cancellation, so obsolete runs held runners while the live queue entry
  waited (Refs #5403). GitHub re-evaluates job `if` conditions on cancel and
  `always()` evaluates true. A step-level `cancelled()` guard was tried first
  and did not fire live: for a job scheduled after a cancel the runner
  evaluates `cancelled()` before the cancellation reaches it, so the job-level
  condition is the reliable discriminator.

### Evidence

- New workflow-contract tests in `scripts/ci/tests/delivery-workflow.test.py`
  fail on the pre-change workflows (`always()` on `test`, the `full_validation`
  caller, `nightly_report`, `macos_check` and `gate`) and pass after the
  change, along with the rest of the suite.
- `actionlint` is clean on both workflows and both parse as YAML.
