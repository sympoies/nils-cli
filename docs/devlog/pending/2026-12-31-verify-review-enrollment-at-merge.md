## 2026-12-31 - Verify review enrollment and historical risk at merge
<!-- devlog-id: 2026-12-31-verify-review-enrollment-at-merge -->

### Result

- Direct merge and queue admission verify publication times, historical tiers
  and grant authority through the merge provider.

### Why / context

- A writer can hide enrollment or understate an earlier head through its
  provider configuration.

### Evidence

- Separate writer and merger fixtures exercise both routes, rollback,
  reassignment and recovery after a rebase.

### Links

- <https://github.com/sympoies/nils-cli/issues/5250>
