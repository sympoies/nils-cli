## 2026-12-30 - Fence interrupted closes and account-bound start replay
<!-- devlog-id: 2026-12-30-lifecycle-operation-readback -->

### Result

- Refuse unproved managed termination recovery and defer launch confirmation
  through account binding and prompt acknowledgement.
- Track local parent presence separately from the stored link and preserve
  permission checks with enforcement disabled.

### Why / context

- A launch ID cannot identify the close that started teardown. A running
  session cannot prove prompt submission. Remote parents and already orphaned
  links need no local parent record.

### Evidence

- Focused HTTP and CLI regressions for pending markers, parent races, control
  failures, permission checks and request-key transport.

### Links

- Refs #4883
