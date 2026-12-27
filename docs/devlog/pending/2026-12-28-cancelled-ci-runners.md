## 2026-12-28 - ci: cancelled runs release their runners
<!-- devlog-id: 2026-12-28-cancelled-ci-runners -->

### Result

- The required test check keeps always() and fails fast through a cancelled()
  guard step, so a queued copy of a cancelled run ends in seconds instead of
  holding a runner for the full suite, and a skipped required check can never
  report as Success.
- The full_validation caller, nightly_report, macos_check and gate use
  !cancelled() instead of always(); failure paths, retry plans and the final
  gate decide as before, and only a cancelled run skips them.

### Why / context

- A cancelled merge-group run kept its always() jobs running or started them
  after cancellation, so obsolete runs held runners while the live queue entry
  waited (Refs #5403). GitHub re-evaluates job if conditions on cancel and
  always() evaluates true, while a skipped required check reports as Success.

### Evidence

- New workflow-contract tests in `scripts/ci/tests/delivery-workflow.test.py`
  fail on the pre-change workflows (no `cancelled()` guard on `test`;
  `always()` on the `full_validation` caller, `nightly_report`, `macos_check`
  and `gate`) and pass after the change, along with the rest of the suite.
- `actionlint` is clean on both workflows and both parse as YAML.
