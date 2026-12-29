## 2026-12-29 - Close agy conversations created after a clear timeout
<!-- devlog-id: 2026-12-29-agy-late-clear-close -->

### Result

- The bridge asks agy to close an abandoned conversation once when a timed-out
  `session/new` succeeds late. The served conversation stays usable even if agy
  refuses or ignores the close.

### Why / context

- A retry can receive the same conversation and still fail mode selection.
  Only adopting the conversation cancels its queued close.
- Prompts and closes share increasing request IDs. Remembering the latest
  close and the prompt then in flight lets the bridge ignore delayed replies
  without retaining an ID for every unanswered close.

### Evidence

- Seven scripted ACP assertions reproduced the missing close before the fix.
  All 25 focused tests passed after rebuilding the bridge.
- Two further regressions failed before the review fixes. All 23 focused
  protocol and turn tests then passed, including a refused retry and 17
  silent closes followed by a delayed reply.

### Links

- Refs #5227
