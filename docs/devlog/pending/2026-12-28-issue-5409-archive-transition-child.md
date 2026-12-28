## 2026-12-28 - Stop a timed-out archive reconcile child
<!-- devlog-id: 2026-12-28-issue-5409-archive-transition-child -->

### Result

- A transition that times out now kills and reaps its archive reconcile child
  instead of leaving it running
- A stopped run leaves its batch file; the next run of the same command
  continues it, so a later run still stores the missing turns

### Why / context

- The leftover child could write state/archive-batches after the fixture
  tempdir was dropped, failing the tempdir-leak probe

### Evidence

- The four new unit tests for the wait helper and all 17 `archive_transition`
  integration tests pass with retries disabled.
- A forced-delay reproduction, which holds every `mkdir` of the traced
  transition for three seconds, fails on the pre-fix code because the run
  writes `state/archive-batches` after the transition returns, and passes
  with the fix.
- The no-exemption tempdir probe with retries disabled passed 10 consecutive
  runs of the leaking test and reported nothing left behind.
