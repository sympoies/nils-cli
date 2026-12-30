## 2026-12-30 - Share managed Claude transcript discovery
<!-- devlog-id: 2026-12-30-issue-5466-managed-history -->

### Result

- History matches multiple managed Claude IDs in a single walk and reuses
  ordinary files for listing.

### Why / context

- Probing each ID in each project could spend the entire 10,000-entry allowance
  on a small catalog. Single-ID lookup still reaches later projects directly.

### Evidence

- The frozen-clock pagination test failed before the change and now lists all
  604 synthetic transcripts. Cost and deadline regressions passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/5466>
