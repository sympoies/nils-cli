## 2026-12-29 - Restore macOS coverage for 17 session tests
<!-- devlog-id: 2026-12-29-agent-session-macos-coverage -->

### Result

- Re-enabled seven guarded sends, nine mailbox tests and the live agy writer.
  Receipt state failures now include the deferral detail.

### Why / context

- The compiled tmux models in #5104 and #5231 removed interpreter startup from
  the send budgets. The writer separately required 99 sleep launches before its
  5,000th file.

### Evidence

- With a 120 ms pause per batch, the writer missed the 10 s check twice on
  Linux. Writing the first 5,000 files before pausing passed the same check
  with the delay in place.

### Links

- [Run bases and reproduction
  matches](https://github.com/sympoies/nils-cli/issues/5059#issuecomment-8182598383)

### Follow-ups

- Refs #5059 for macOS merge-group verification and the separate HTTP
  federation quarantine.
