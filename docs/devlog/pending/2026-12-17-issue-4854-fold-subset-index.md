## 2026-12-17 - Devlog fold stays valid when fragments merge first
<!-- devlog-id: 2026-12-17-issue-4854-fold-subset-index -->

### Result

- The fold gate accepts a fold whose generated pending index omits entries of
  retained fragments. The queue candidate carries no preparation base; the rest
  of the README, month files and fragments stay exact.

### Why / context

- A serial merge queue made each fold go stale when an unrelated fragment
  landed first, costing a slot or a regeneration.

### Evidence

- devlog-policy.test.py covers a fragment merging first and rejects an invented
  entry, appended README text and a removed pending marker.

### Links

- <https://github.com/sympoies/nils-cli/issues/4854>
