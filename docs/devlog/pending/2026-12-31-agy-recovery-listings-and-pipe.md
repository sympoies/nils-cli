## 2026-12-31 - Account for both agy process listings and readable updates
<!-- devlog-id: 2026-12-31-agy-recovery-listings-and-pipe -->

### Result

- A descendant missing from the verified trees in either listing blocks front
  replacement for the entire recovery. The bridge checks pipe readiness before
  and after the pre-close scan.

### Why / context

- A child can appear between listings and leave the pane on close. A tool
  update can reach the pipe during a scan while both reader buffers are empty.

### Evidence

- Both escaped-child and both split-write tests failed before the fix. All four
  and two partial-frame controls passed 20 times each on macOS without retries.

### Links

- <https://github.com/sympoies/nils-cli/pull/5600>
