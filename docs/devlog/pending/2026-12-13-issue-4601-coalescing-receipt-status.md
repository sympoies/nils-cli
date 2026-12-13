## 2026-12-13 - Expose admitted routine coalescing receipt state in broker status
<!-- devlog-id: 2026-12-13-issue-4601-coalescing-receipt-status -->

### Result

- agent-session broker status now projects the admitted receipt's
  routine_interval_seconds, routine_last_submitted_at_epoch and
  urgent_generation alongside the queued and notified generations in its
  read-only, content-free notification diagnostic.

### Why / context

- A mailbox wake controller could not tell whether an unread notification was
  deferred by the admitted routine coalescing window: broker status omitted the
  receipt's coalescing interval, last routine submission time and urgent
  generation, while message audit only reports the configured policy, which can
  differ from the admitted receipt.

### Evidence

- New stable-interface test covers queued-in-window, due-window-elapsed,
  urgent, submitted and never-admitted receipts and asserts the exact projected
  fields, the null epoch for a never-submitted receipt, unchanged registry
  bytes and absence of message content; recorded red before the projection
  edit.

### Links

- <https://github.com/sympoies/nils-cli/issues/4601>
