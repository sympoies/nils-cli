## 2027-01-01 - Rotate a live review coordinator without revoking the review
<!-- devlog-id: 2027-01-01-issue-4296-live-review-coordinator -->

### Result

- The recorded coordinator can transfer one active assignment to a verified
  live successor. Inspection and recovery use the effective owner.
- One table governs excluded ownership markers. A transfer alone cannot
  start a ledger. Inspection and merge enrollment check whether an assignment
  remains after replay. Edits can identify an outsider but cannot enter replay.
- When a transfer races an observation, PR comments preserve both writes.

### Why / context

- A separate ledger event preserves the publication interval and assignment
  generation. Local proof comes from the installed broker and board to exclude
  caller-selected identity tools.
- Public links cannot prove authorship. A new login may belong to an allowed
  publisher. Readers stop when missing evidence leaves ownership uncertain.

### Evidence

- Synthetic replay and provider tests cover rotation, retained PASS, authority,
  concurrent writes and unverified acknowledgements. The base reader rejected
  the new record kind. A generated table checks 20,736 combinations.
  Short ledgers compare ownership after evidence loss or outsider removal.
  Command fixtures cover initial assignment, both inspection modes, checks,
  recovery, observation and both merge previews on empty and populated ledgers.

### Links

- Refs #4296
