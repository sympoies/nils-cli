## 2026-12-13 - route merge_group macOS clippy to the macos-15 hosted pool
<!-- devlog-id: 2026-12-13-issue-4597-macos-clippy-pool -->

### Result

- macos_clippy and macos_clippy_retry request macos-15 as the default hosted
  fallback instead of macos-latest; the capacity retry now expects and detects
  a clippy job on macos-15

### Why / context

- macos-latest resolves to the capacity-constrained macOS 26 arm64 pool, so
  merge_group clippy was repeatedly cancelled after about 15 minutes with no
  runner while the macos-15 pool used by the test partitions acquired runners;
  routing clippy to macos-15 moves it to the pool with demonstrated capacity

### Evidence

- test-first evidence: the delivery-workflow and capacity contract tests were
  updated to expect macos-15 and recorded red, then green after the workflow
  and capacity-script change; 16 delivery-workflow and 8 capacity tests pass;
  the PR merge_group run exercises the new pool

### Links

- Issue: <https://github.com/sympoies/nils-cli/issues/4597>
