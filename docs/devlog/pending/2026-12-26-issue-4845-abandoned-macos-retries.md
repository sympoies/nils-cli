## 2026-12-26 - Keep later macOS retries available after an unassigned job
<!-- devlog-id: 2026-12-26-issue-4845-abandoned-macos-retries -->

### Result

- Both merge group partitions can plan the second and third retries after an
  abandoned dependency. A cancelled workflow still starts no retries.

### Why / context

- An unacquired runner produces a cancelled jobs API record but an abandoned
  dependency result. The capacity classifier still checks the job and
  annotations before scheduling another attempt.

### Evidence

- The workflow replay failed three cases before the change. All seven now pass
  with the actual retry conditions, including the cancelled run. Actionlint
  passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/4845>
