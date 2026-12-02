## 2026-12-01 - Recover retired coordinators after default branch advances
<!-- devlog-id: 2026-12-01-review-handoff-merge-base-recovery -->

### Result

- Recovery accepts a provider base that is the merge-base of the PR head and
  cached default branch tip.

### Why / context

- The provider base can lag unrelated default-branch commits while the handoff
  still binds the exact PR head; supervisor policy remains read from the
  provider base.

### Evidence

- Synthetic recovery fixtures cover disjoint and overlapping changes and
  changed-head refusal.

### Links

- <https://github.com/sympoies/nils-cli/issues/4333>
