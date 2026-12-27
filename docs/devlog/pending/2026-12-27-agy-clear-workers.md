## 2026-12-27 - Retire the previous agy conversation after a confirmed clear
<!-- devlog-id: 2026-12-27-agy-clear-workers -->

### Result

- The bridge sends session/close after switching conversations and filters late
  replies, including split answers during a retry or login reload.

### Why / context

- An extra worker can prevent the bridge from proving that a worker with an
  open tool call exited after login expiry.

### Evidence

- Five regression assertions failed before the fixes. All 21 focused protocol
  and scripted provider tests passed afterward.

### Links

- Refs #5227
- Refs #5216

### Follow-ups

- Verify the worker count after three clears with real agy.
