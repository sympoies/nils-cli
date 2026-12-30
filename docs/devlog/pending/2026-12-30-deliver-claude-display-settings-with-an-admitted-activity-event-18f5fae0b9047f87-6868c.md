## 2026-12-30 - Deliver Claude display settings with an admitted activity event
<!-- devlog-id: 2026-12-30-deliver-claude-display-settings-with-an-admitted-activity-event-18f5fae0b9047f87-6868c -->

### Result

- A managed Claude dispatch can record its event and projected model settings
  with one helper start. Archive delivery and identity receipts remain
  separate.

### Why / context

- Synthetic traces showed a second process for display settings on both
  pre-tool and post-tool events.

### Evidence

- The real-binary fixture checks helper starts, persisted settings, activity
  and archive records in both upgrade orders. The transport tests cover
  rejection, interrupted delivery and privacy.

### Links

- Refs #4472
