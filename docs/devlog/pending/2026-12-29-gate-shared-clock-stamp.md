## 2026-12-29 - Gate queue stamps use the shared wall clock
<!-- devlog-id: 2026-12-29-gate-shared-clock-stamp -->

### Result

- Gate tickets are stamped and aged on one host-shared clock
  (CLOCK_UPTIME_RAW on macOS, CLOCK_MONOTONIC elsewhere) instead of the
  per-interpreter monotonic_ns(), so same-priority waiters are served in
  arrival order across Python versions and wall-clock steps. Under
  admission.lock, acquire scans the queue first and stamps above both the
  gate clock and every queued stamp, keeping the file-name queue order, so
  old and new scanners always pick the same ticket.

### Why / context

- On macOS, monotonic_ns() has a different origin per interpreter, so a later
  caller could sort ahead of one queued for over an hour and queue age was
  wrong by the same offset. The raw wall clock can also step or repeat, so a
  bare wall-clock stamp cannot order a queue either.

### Evidence

- New GateUnits tests for divergent monotonic origins, clock steps and equal
  readings, legacy/new publication order in both directions, and shared-clock
  age failed before the change and pass after; full gate-resources,
  gate-throttle, gate-effective-limits and gate-stale-slice suites pass.

### Links

- <https://github.com/sympoies/nils-cli/issues/5495>
