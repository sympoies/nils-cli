## 2026-12-29 - Drain serve helpers before test fixture cleanup
<!-- devlog-id: 2026-12-29-issue-4955-serve-helper-drain -->

### Result

- The daemon ownership and usage fixtures request shutdown and wait for serve
  to finish background work. A drain timeout fails the test.

### Why / context

- Killing serve immediately could leave tmux and provider helpers in separate
  process groups writing into a temporary directory during cleanup.

### Evidence

- The leak probe went from failures to clean results across 10 ownership runs
  and 60 reset runs. Ten disconnected-reset runs and 50 related tests also
  passed without leaks.

### Links

- <https://github.com/sympoies/nils-cli/issues/4955>
- <https://github.com/sympoies/nils-cli/issues/5457>
