## 2026-12-28 - Bind review risk to provider evidence
<!-- devlog-id: 2026-12-28-trusted-review-risk -->

### Result

- The classifier reads a pinned repository policy and reconciles PR file rows
  with both immutable trees before computing tier and production line count.

### Why / context

- A head-controlled policy or omitted rename source could hide a protected
  path. A confirmed missing policy keeps the existing review flow.

### Evidence

- Offline provider fixtures cover moving references, tree truncation, policy
  replacement, modes, removals and rename endpoints. Classifier tests cover all
  four tiers and line counts.

### Links

- <https://github.com/sympoies/nils-cli/issues/5250>
