## 2027-01-02 - Review ledger identities in lifecycle decisions
<!-- devlog-id: 2027-01-02-issue-4884-handoff-lifecycle-contract -->

### Result

- The shared evaluator binds assignment, surrender and recovery to separate
  steps and exact ledger events.

### Why / context

- Review records retain session digests. Full session decisions still require
  machine and incarnation proof, and the writer authenticates ledger
  participants separately.

### Evidence

- The nils-common lifecycle suite passed 17 tests and the agent-session
  lifecycle_decisions suite passed 12 tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/4884>
