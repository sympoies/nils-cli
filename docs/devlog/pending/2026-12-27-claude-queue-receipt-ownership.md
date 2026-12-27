## 2026-12-27 - Bind Claude queue evidence to the paste that produced it
<!-- devlog-id: 2026-12-27-claude-queue-receipt-ownership -->

### Result

- Reserve queue records across the initial wait and receipt lookup. Prefer the
  exact user turn for history and match a wrapped caption after image labels.

### Why / context

- The same queued message can appear twice, once at enqueue and again when a
  running turn absorbs it. Matching text alone let a later send confirm an
  earlier lost attempt.

### Evidence

- Two receipt regressions failed before the repair and passed after it. A
  synthetic Claude Code 2.1.354 capture showed an image label followed by a
  wrapped 141-line caption. Its regression also failed first and then passed.

### Links

- <https://github.com/sympoies/nils-cli/pull/5347>
