## 2026-12-31 - Reserve probe bytes in large worktree tests
<!-- devlog-id: 2026-12-31-issue-4853-listing-budget -->

### Result

- Queue runs create 320 files per case. Scheduled Linux validation keeps the
  original 36,000 tracked and 40,000 ignored files.

### Why / context

- Prefixing the Git output leaves 64 KiB for the real listing under the
  unchanged 8 MiB cap. The CLI and its subprocesses need no test switch.

### Evidence

- The three focused tests passed. Buffering the staged inventory broke both
  removal cases and dropping truncation broke restore.

### Links

- <https://github.com/sympoies/nils-cli/issues/4853>
