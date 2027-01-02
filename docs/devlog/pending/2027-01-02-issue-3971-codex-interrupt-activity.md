## 2027-01-02 - Settle confirmed Codex owner interrupts without a later turn
<!-- devlog-id: 2027-01-02-issue-3971-codex-interrupt-activity -->

### Result

- Owner interruption records the exact terminal outcome once. Thread-only idle
  and pane markers cannot close a turn.

### Why / context

- A matching interrupted notification bypassed the success-only activity
  writer. Terminal readbacks returned an HTTP result without updating the
  journal.

### Evidence

- Five fake app-server cases returned HTTP 200 with an inferred unknown phase
  on main. The route tests check the subsequent phase, source, outcome and
  journal count.

### Links

- <https://github.com/sympoies/nils-cli/issues/3971>
