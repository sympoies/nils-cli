## 2026-12-03 - Wait for release fold required jobs
<!-- devlog-id: 2026-12-03-wait-for-release-fold-required-jobs-18ed7e1486a2fc50-1362 -->

### Result

- Fold admission waits for pending required jobs and reports terminal failures
  or timeout.

### Why / context

- A completed CI run can expose required jobs before every job reaches a
  terminal state.

### Evidence

- Synthetic provider admission tests cover pending success, failure, and
  timeout.

### Links

- <https://github.com/sympoies/nils-cli/issues/4232>
