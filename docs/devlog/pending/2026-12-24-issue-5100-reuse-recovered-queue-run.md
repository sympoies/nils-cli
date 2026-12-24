## 2026-12-24 - Reuse a passed merge-queue validation after a cancelled Mac attempt
<!-- devlog-id: 2026-12-24-issue-5100-reuse-recovered-queue-run -->

### Result

- A release reuses a completed merge-queue run when every full-validation job
  and marker passed, although GitHub concluded the run as a failure.
- The only accepted unsuccessful job is a macOS partition attempt that no
  runner took and whose later retry passed.

### Why / context

- A cancelled first attempt made the release repeat a validation that the same
  tree had already passed.

### Evidence

- A replay of merge-queue run 51158762084 was refused before the change.

### Links

- <https://github.com/sympoies/nils-cli/issues/5100>
