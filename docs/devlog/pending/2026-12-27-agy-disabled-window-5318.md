## 2026-12-27 - Report agy weekly exhaustion when the five-hour window is disabled
<!-- devlog-id: 2026-12-27-agy-disabled-window-5318 -->

### Result

- The named quota check and session admission report exhaustion when a disabled
  five-hour row matches a zero weekly limit in the same model group.

### Why / context

- A disabled row has no percentage. An unmatched marker or an unrelated unknown
  row keeps the check unverified.

### Evidence

- Synthetic usage, named diagnostics and session creation reproduced the
  failure before the change and passed after it. Controls cover reversed order,
  distinct groups and positive weekly quota before rounding.

### Links

- Refs #5318
