## 2026-12-31 - Reserve probe bytes in large worktree tests
<!-- devlog-id: 2026-12-31-issue-4853-listing-budget -->

### Result

- Local, pull request and merge group runs create 320 files per case.
  Other Linux CI events, including nightly and direct release validation,
  keep the original 36,000 tracked and 40,000 ignored files.

### Why / context

- Prefixing the Git output leaves 64 KiB for the real listing under the
  unchanged 8 MiB cap. The CLI and its subprocesses need no test switch.
- A release reusing merge group results relies on the last nightly run for
  full-size coverage.

### Evidence

- The three focused tests passed. Buffering the staged inventory broke both
  removal cases and dropping truncation broke restore.

### Links

- <https://github.com/sympoies/nils-cli/issues/4853>
