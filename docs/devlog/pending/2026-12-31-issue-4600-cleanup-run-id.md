## 2026-12-31 - Reuse one run id in the cleanup retention reclaim test
<!-- devlog-id: 2026-12-31-issue-4600-cleanup-run-id -->

### Result

- The agent-out cleanup-retention integration test now samples the run id once
  and reuses it, so creating the fresh run and looking up its plan row cannot
  straddle a second boundary.
- A new test drives the same scenario with two clock samples that straddle a
  second boundary; it fails before the fix and passes after.

### Why / context

- The test sampled the real clock twice: once to create today's run directory
  and once to look up its plan row. A clock crossing a second boundary between
  the samples handed the lookup a different run id with no plan row, failing
  the test intermittently in CI.
- A fixed time cannot replace the clock here because the retention cutoff
  derives from the real clock and a fresh run must stay preservable; the
  maintainer direction is to compute the id once and reuse it.

### Evidence

- Test-first record: the boundary-straddling test failed before the fix with
  the missing plan-row lookup and passes after; the affected integration suite
  and the local-fast gate pass after the fix.

### Links

- Refs #4600
