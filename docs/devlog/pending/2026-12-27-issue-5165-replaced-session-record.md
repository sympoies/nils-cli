## 2026-12-27 - Read a session record again when another writer replaces it
<!-- devlog-id: 2026-12-27-issue-5165-replaced-session-record -->

### Result

- metadata show and metadata attach open session.json again, at most five
  times, when another writer replaced it between the open and the check. If
  each attempt finds a replaced file, they return the retryable error
  metadata-session-record-busy.

### Why / context

- A rename leaves the open file with link count 0. The check for exactly one
  link refused it as metadata-session-record-untrusted and told the caller to
  repair a record that was fine. This is the likely cause of a rare CI failure
  of the concurrent attach test. The CI failure itself was not reproduced.

### Evidence

- A debug variable replaces the record between the open and the check, so the
  tests do not depend on timing. They failed before the change with the
  untrusted error and pass after it.

### Links

- <https://github.com/sympoies/nils-cli/issues/5165>
