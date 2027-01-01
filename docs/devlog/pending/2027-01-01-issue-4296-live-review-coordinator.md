## 2027-01-01 - Rotate a live review coordinator without revoking the review
<!-- devlog-id: 2027-01-01-issue-4296-live-review-coordinator -->

### Result

- The recorded coordinator can transfer one active assignment to a verified
  live successor. Inspection and recovery use the effective owner.

### Why / context

- A separate ledger event preserves the publication interval and assignment
  generation. Local proof comes from the installed broker and board to exclude
  caller-selected identity tools.

### Evidence

- Synthetic replay and provider tests cover rotation, retained PASS, authority,
  concurrent writes and unverified acknowledgements. The base reader rejected
  the new record kind.

### Links

- Refs #4296
