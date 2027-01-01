## 2027-01-01 - Rotate a live review coordinator without revoking the review
<!-- devlog-id: 2027-01-01-issue-4296-live-review-coordinator -->

### Result

- The recorded coordinator can transfer one active assignment to a verified
  live successor. Inspection and recovery use the effective owner.
- Readers ignore unrelated markers. With a bound publisher policy, a valid
  handoff or transfer linked to the retained chain needs REST evidence.
  When a transfer races an observation, PR comments preserve both writes.

### Why / context

- A separate ledger event preserves the publication interval and assignment
  generation. Local proof comes from the installed broker and board to exclude
  caller-selected identity tools.
- Public links cannot prove authorship. A new login may belong to an allowed
  publisher. Readers stop when missing evidence leaves ownership uncertain.

### Evidence

- Synthetic replay and provider tests cover rotation, retained PASS, authority,
  concurrent writes and unverified acknowledgements. The base reader rejected
  the new record kind.

### Links

- Refs #4296
