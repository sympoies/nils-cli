## 2026-12-29 - Close agy conversations created after a clear timeout
<!-- devlog-id: 2026-12-29-agy-late-clear-close -->

### Result

- The bridge asks agy to close an abandoned conversation once when a timed-out
  `session/new` succeeds late. The served conversation stays usable even if agy
  refuses or ignores the close.

### Why / context

- Dropping late frames left a worker running. Deferring the close until the
  exchange ends lets a retry claim the same conversation safely.

### Evidence

- Seven scripted ACP assertions reproduced the missing close before the fix.
  All 25 focused tests passed after rebuilding the bridge.

### Links

- Refs #5227
