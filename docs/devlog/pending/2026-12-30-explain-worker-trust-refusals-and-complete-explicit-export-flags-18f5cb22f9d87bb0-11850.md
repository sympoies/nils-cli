## 2026-12-30 - Explain worker trust refusals and complete explicit export flags
<!-- devlog-id: 2026-12-30-explain-worker-trust-refusals-and-complete-explicit-export-flags-18f5cb22f9d87bb0-11850 -->

### Result

- Worktree removal reports the failed worker check and a fixed remedy without
  disclosing the installation path. Bash completes flags after an explicit
  codex-cli auth remote export.

### Why / context

- The probe previously kept only the domain code. Help-based completion checks
  cannot see hidden commands, and snapshot checks matched a generator that
  removed the entire export case.

### Evidence

- The group-writable parent and Bash candidate regressions failed before the
  fixes. All 72 worktree integration tests and four completion smoke tests
  passed afterward.

### Links

- Refs #5128
- Refs #5160
