## 2026-12-31 - Give worktree removal recovery its own bounded budget
<!-- devlog-id: 2026-12-31-worktree-remove-recovery-budget -->

### Result

- worktree removal recovery now runs under the maximum probe budget instead of
  sharing the default removal budget, and a failed recovery whose target is
  still registered names the in-place git checkout plus retry route

### Why / context

- On a slow filesystem the destructive removal can exhaust the default 15s
  bound, and the recovery materializing a several-thousand-file tree shares
  that same bound, so recovery can time out too and leave a half-removed
  tree; an injected reproduction shows exactly the state reported in #5591,
  and the recreate hint was unrunnable while the target remained registered

### Evidence

- New integration tests cover the timeout-restore-every-file and failed-hint
  contracts; the failing states were recorded test-first via
  test-first-evidence

### Links

- <https://github.com/sympoies/nils-cli/issues/5591>
