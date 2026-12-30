## 2026-12-29 - Gate queue stamps use the shared steady clock
<!-- devlog-id: 2026-12-29-gate-shared-clock-stamp -->

### Result

- Gate tickets use CLOCK_UPTIME_RAW on macOS and CLOCK_MONOTONIC
  elsewhere for both queue order and elapsed wait. Under admission.lock,
  the writer removes dead tickets and uses the later of the clock reading
  and one nanosecond past the largest live stamp. Equal readings preserve
  arrival order. Both scanners still sort by filename.

### Why / context

- Xcode Python 3.9 starts monotonic_ns() near zero in each process. A later
  caller could pass a waiter queued for over an hour, and the reported age
  could differ by the same offset. An older script running on that interpreter
  can still issue a near-zero ticket until the checkout is updated.

### Evidence

- With a wall-clock writer, a later previous-version caller took the released
  slot when it polled first. The steady-clock writer passes both publication
  orders, the equal-reading case and the age checks across wall-clock steps.

### Links

- <https://github.com/sympoies/nils-cli/issues/5495>
