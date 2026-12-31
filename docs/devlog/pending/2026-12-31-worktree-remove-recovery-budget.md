## 2026-12-31 - Give worktree removal recovery its own bounded budget
<!-- devlog-id: 2026-12-31-worktree-remove-recovery-budget -->

### Result

- Recovery uses the maximum probe budget. A verified target with no omissions
  gets a missing-only checkout from the snapshot or recorded HEAD through a
  temporary index. Other failed or partial recoveries get a read-only check.

### Why / context

- The injected delay reproduced a timeout during both removal and recovery.
  The original incident's cause remains unknown. A blanket checkout could
  erase surviving edits, and registration alone cannot prove the target's
  Git pointer works.

### Evidence

- The large-tree test checks complete restoration and retry. The macOS
  regressions execute the suggested command with and without a snapshot,
  check surviving edits and index contents, and exercise a broken pointer.

### Links

- <https://github.com/sympoies/nils-cli/issues/5591>
