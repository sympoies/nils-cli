## 2027-01-01 - Distinguish missing queue data from confirmed absence
<!-- devlog-id: 2027-01-01-issue-4017-queue-observation -->

### Result

- Added a strict GitHub queue read and an opt-in single attempt for writes
  guarded by fresh observations.

### Why / context

- Lifecycle reads can return null for unavailable queue data. Retrying or
  replaying a write later would reuse a stale observation.

### Evidence

- Checked the GitHub GraphQL PullRequest and MergeQueueEntry fields against the
  queue observation fixtures.

### Links

- <https://github.com/sympoies/nils-cli/issues/4017>
