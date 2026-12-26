## 2026-12-26 - Scope GitHub App writes to appended comments
<!-- devlog-id: 2026-12-26-scope-github-app-writes-to-appended-comments-18f4b6a4dbc006a1-259ded -->

### Result

- An opted-in App can append issue and pull request comments with a
  repository-specific token. Other readers can retain a ledger record by
  verifying its configured actor and App IDs.
- App authentication status remains a read. A rate-limited read may use
  its configured fallback once. A throttled comment records the failure
  under the App without retrying as another principal.

### Why / context

- A bot can lack collaborator association. Publisher evidence must be checked
  before parsing the chain, and comment authority must stay separate from reads
  and queued writes.

### Evidence

- The opt-in policy assertion failed before implementation. All 79 focused
  identity, queue and handoff tests passed with fake providers.
- Regression tests reproduced a denied status check and a false
  same-credential skip. Both passed after the read fixes, along with the
  comment audit and credential isolation checks.

### Links

- Refs #4960
