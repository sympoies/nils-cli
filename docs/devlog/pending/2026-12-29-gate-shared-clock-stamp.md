## 2026-12-29 - Gate queue stamps use the shared wall clock
<!-- devlog-id: 2026-12-29-gate-shared-clock-stamp -->

### Result

- Gate tickets are stamped with time.time_ns() instead of the per-interpreter
  monotonic_ns(), so same-priority waiters are served in arrival order across
  Python versions; queue age is computed from the same shared clock, with
  previous-version tickets falling back to their recorded arrival time.

### Why / context

- On macOS, monotonic_ns() has a different origin per interpreter, so a later
  caller could sort ahead of one queued for over an hour and queue age was
  wrong by the same offset.

### Evidence

- New GateUnits tests for divergent monotonic origins and shared-clock age
  failed before the change and pass after; full gate-resources, gate-throttle,
  gate-effective-limits and gate-stale-slice suites pass.

### Links

- <https://github.com/sympoies/nils-cli/issues/5495>
