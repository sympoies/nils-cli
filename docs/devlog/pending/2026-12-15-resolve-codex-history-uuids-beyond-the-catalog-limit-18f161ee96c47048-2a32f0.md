## 2026-12-15 - Resolve Codex history UUIDs beyond the catalog limit
<!-- devlog-id: 2026-12-15-resolve-codex-history-uuids-beyond-the-catalog-limit-18f161ee96c47048-2a32f0 -->

### Result

- Exact history queries locate a dated Codex rollout and make its messages
  available even when the general catalog is truncated.

### Why / context

- The bounded scan can omit a live session. Its UUID and rollout filename
  narrow discovery to specific dates without increasing the listing budget.

### Evidence

- The current-day fixture returned zero rows before the fix. With 10,001 older
  entries it now returns one exact row and its latest message while listing
  remains truncated.

### Links

- <https://github.com/sympoies/nils-cli/issues/4785>
