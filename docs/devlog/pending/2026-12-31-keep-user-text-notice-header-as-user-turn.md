## 2026-12-31 - Keep unbound user text with notice headers as user turns
<!-- devlog-id: 2026-12-31-keep-user-text-notice-header-as-user-turn -->

### Result

- Removed the header-only notice fallback across paged, incremental, and live
  history and previews; unbound user rows with notice headers stay user turns
  with author unknown.
- Added Codex start --notice-kind launch receipts pinned to the launch's first
  bound conversation.
- Distinguished incomplete receipt lookups from missing receipts so unfinished
  lookups keep notice classification with author unknown without caching.

### Why / context

- A person pasting a valid agent-notice header in a session without a receipt
  cutoff should stay a user turn rather than becoming a machine notice (Refs
  #4803).

### Evidence

- Added targeted unit tests for Claude/Codex unbound headers, receipt-bound vs
  typed copies, post-clear cards with notice headers, Codex launch notices, and
  expired-deadline incomplete lookups; ran local-fast CI gate.

### Links

- <https://github.com/sympoies/nils-cli/issues/4803>
