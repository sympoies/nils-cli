## 2026-12-30 - Keep finished tool identities through late start delivery
<!-- devlog-id: 2026-12-30-finished-tool-replay -->

### Result

- Activity ignores starts matching the last 64 distinct finished calls of a
  turn, including reconciled denials.

### Why / context

- Claude hook retries can have fresh event IDs. Managed Codex command items
  have stable IDs, but a result can arrive before the first start. Expiring a
  finished identity must leave open-call tracking complete.

### Evidence

- Five fixture assertions reproduced false in-flight timestamps before the fix.
  All 13 focused tests passed after it.

### Links

- <https://github.com/sympoies/nils-cli/pull/5544>
