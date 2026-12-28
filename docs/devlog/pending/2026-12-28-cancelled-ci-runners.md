## 2026-12-28 - ci: cancelled runs release their runners
<!-- devlog-id: 2026-12-28-cancelled-ci-runners -->

### Result

- The Linux suite moved from the required `test` check to a worker job,
  `test_suite`, with plain event predicates and no `always()` or
  `!cancelled()`. A cancellation stops a running copy and skips a queued
  one, releasing the runner; a failed `changes` skips the worker through
  the default needs condition.
- The required check name `test` is now a short `always()` aggregator over
  `changes` and `test_suite` that succeeds only when both succeeded and
  fails closed on failure, cancelled, skipped or empty. A job skipped by
  its `if` reports as Success and does not block merging, so the required
  check is never a skip: a failed `changes` or a cancelled run still
  blocks the merge.
- The `full_validation` caller, `nightly_report`, `macos_check` and `gate`
  use `!cancelled()` instead of `always()`; failure paths, retry plans and
  the final gate decide as before, and only a cancelled run skips them.
- Release reuse now also requires exactly one successful
  `full_validation / macos_check` job, so a run whose macOS check was
  skipped or missing is not accepted as full validation.

### Why / context

- A cancelled merge-group run kept its `always()` jobs running or started them
  after cancellation, so obsolete runs held runners while the live queue entry
  waited (Refs #5403). GitHub re-evaluates job `if` conditions on cancel and
  `always()` evaluates true. A step-level `cancelled()` guard was tried first
  and did not fire live: for a job scheduled after a cancel the runner
  evaluates `cancelled()` before the cancellation reaches it, so the job-level
  condition is the reliable discriminator. Putting `!cancelled()` directly
  on the required `test` check was not relied on either: whether a
  multi-predicate condition ends as cancelled or skipped is not guaranteed
  by construction, and a skipped required check would pass. The worker and
  aggregator split removes that ambiguity. Measured live on the pull
  request (run 52217872818, normal `gh run cancel`, no `--force`): the
  worker stops 3 seconds after the request when queued and 20 seconds
  after it when 96 seconds into the suite, and the required `test`
  aggregator ends as failure in every case.

### Evidence

- New workflow-contract tests in `scripts/ci/tests/delivery-workflow.test.py`
  cover the worker predicates, the aggregator structure and its
  success/failure/cancelled/skipped/empty matrix for each need; they fail
  on the pre-change workflows and pass after the change, along with the
  rest of the suite.
- `actionlint` is clean on both workflows and both parse as YAML.
