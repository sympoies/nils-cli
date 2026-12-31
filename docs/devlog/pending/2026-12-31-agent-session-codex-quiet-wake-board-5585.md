## 2026-12-31 - agent-session: admit quiet Codex systemError wakes and show quiet state on board (#5585)
<!-- devlog-id: 2026-12-31-agent-session-codex-quiet-wake-board-5585 -->

### Result

- Quiet Codex mailbox wakes now verify the bound thread before claiming a
  notice and again under the native write lock. A `systemError` requires a
  terminal latest turn on the same connection. An empty composer is still
  required. Unverified notices stay queued.
- Board text shows `quiet(since <quiet_since>)` for a valid quiet diagnostic.

### Why / context

- A thread error can leave a turn running. Codex can truncate the interrupt
  hint anywhere in a narrow pane, so the provider supplies turn state.
- The five-minute threshold measures inactivity since progress or turn
  start. It provides no separate delay after an error.

### Evidence

- Four mailbox tests failed on `134eed32`. Plain and 33-column captures both
  allowed writes during a running turn. The corrected tests verify zero
  writes for those cases and one write for each terminal status.
- All 16 focused tests passed with retries disabled.

### Links

- Refs #5585
