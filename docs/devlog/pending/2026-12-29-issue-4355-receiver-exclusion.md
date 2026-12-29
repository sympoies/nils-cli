## 2026-12-29 - Record destination evidence for remote mail exclusion
<!-- devlog-id: 2026-12-29-issue-4355-receiver-exclusion -->

### Result

- The receiving daemon can return prior delivery or durably exclude a late
  original. Inbox admission checks the exclusion and envelope expiry inside the
  registry transaction.

### Why / context

- Receipt pressure can erase proof of prior delivery. The same registry write
  records the affected coverage gap, and ordinary mail continues to enter the
  inbox at the evidence limit.

### Evidence

- Baseline nextest assertions reproduced the missing authenticated route and
  delivery after expiry. The focused receiver suite then passed the wire,
  replay, recreation, capacity, and lock-expiry cases.

### Links

- <https://github.com/sympoies/nils-cli/issues/4355>
