## 2026-12-18 - Reduce macOS runner requests in the merge queue
<!-- devlog-id: 2026-12-18-queue-macos-partitions -->

### Result

- Prose-only groups skip macOS. Code groups run Clippy in the first of two
  partitions and retry transient misses on the other pool. Mailbox checks use
  macos-15.

### Why / context

- Sharing a runner avoids a separate acquisition for Clippy.

### Evidence

- Workflow and capacity contracts cover queue selection, pool swaps and
  blocking lint failures.

### Links

- <https://github.com/sympoies/nils-cli/issues/4876>
