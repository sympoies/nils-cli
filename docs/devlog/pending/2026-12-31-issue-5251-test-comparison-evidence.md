## 2026-12-31 - Retain scoped test evidence across review checks
<!-- devlog-id: 2026-12-31-issue-5251-test-comparison-evidence -->

### Result

- Review comparisons retain test source, scoped identities, occurrences and
  positions for both revisions. Go test files and pure renames use verified
  image reads.

### Why / context

- A hunk or a compact key alone cannot show whether a move preserves a complete
  body. The additional reads leave detector 3 confirmation inputs unchanged.

### Evidence

- The focused review handoff unit suite passed 102 tests, including missing Go
  image refusal and duplicate scoped occurrences on a pure rename.

### Links

- <https://github.com/sympoies/nils-cli/issues/5251>
