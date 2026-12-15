## 2026-12-15 - Parse grouped agy usage windows
<!-- devlog-id: 2026-12-15-issue-4797-agy-usage -->

### Result

- Usage reports per-group weekly and five-hour limits and rejects output
  without a usable window.

### Why / context

- The provider can return tab-separated rows inside a JSON string. Reading only
  a windows array produced a successful result with an empty summary.

### Evidence

- The synthetic usage tests reproduced three failures before the fix. All 40
  agy-cli tests passed after it.

### Links

- <https://github.com/sympoies/nils-cli/issues/4797>
