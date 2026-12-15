## 2026-12-16 - Limit merge queue builds before macOS validation starts
<!-- devlog-id: 2026-12-16-issue-4807-merge-queue-builds -->

### Result

- The runbook explains how to set and verify a build concurrency of one for
  the main queue while retaining macOS validation for each group.

### Why / context

- Three code groups can request nine macOS jobs at once. Waiting inside Actions
  would consume the queue timeout before later groups get their runners.

### Evidence

- Checked the active rule and three affected runs. Both CI workflows passed
  actionlint, and the workflow, capacity retry and exact-commit gate tests
  passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/4807>
