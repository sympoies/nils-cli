## 2026-12-29 - Reuse the saved copy while stale draft cleanup is pending
<!-- devlog-id: 2026-12-29-reuse-pending-stale-draft -->

### Result

- One observation reserves its saved draft ID before writing the copy. A retry
  can complete an interrupted metadata write or mark the same copy cleared even
  at the record limit.

### Why / context

- A failed terminal proof left the draft visible. Saving on each delivery
  attempt could fill the store with copies of one draft.

### Evidence

- The restart and interrupted-projection regressions each found two saved
  records instead of one on the original implementation.

### Links

- <https://github.com/sympoies/nils-cli/issues/5473>
