## 2026-12-29 - Gate queue stamps use the shared wall clock
<!-- devlog-id: 2026-12-29-gate-shared-clock-stamp -->

### Result

- Gate tickets are stamped from the shared wall clock through a strictly
  increasing high-water mark allocated under admission.lock, instead of the
  per-interpreter monotonic_ns(), so same-priority waiters are served in
  arrival order across Python versions and wall-clock steps. Previous-version
  tickets order by their file's modification time, which every writer records
  under admission.lock, and queue age is measured on CLOCK_MONOTONIC recorded
  in the owner record when the ticket is created, with file modification time
  as the fallback for previous-version tickets.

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
