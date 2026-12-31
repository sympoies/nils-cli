## 2026-12-31 - Allow test consolidation when crate test lines decrease
<!-- devlog-id: 2026-12-31-issue-5251-crate-test-budget -->

### Result

- A listed test row can grow when the crate loses test lines against the merge
  base. Only that row’s eligible increase is deducted from the test baseline
  total.

### Why / context

- Moving test cases into an existing table can grow one file while reducing the
  suite. Measuring the whole crate includes inline tests and recursive modules
  even below the limit.

### Evidence

- The file-size self-test passed before and after refresh for a ten-line
  increase against losses of eleven, ten and nine. The strict repository audit
  reported zero regressions.

### Links

- <https://github.com/sympoies/nils-cli/issues/5251>
