## 2027-01-01 - Distinguish active assignments from retained review history
<!-- devlog-id: 2027-01-01-issue-4296-active-review-provenance -->

### Result

- Inspection and merge enrollment refuse an excluded handoff without an active
  assignment unless the ownership table establishes an outsider exception.

### Why / context

- Surrender and recovery end the assignment. The latest handoff still supplies
  provenance even after a coordinator transfer.

### Evidence

- Stub merge and inspection fixtures check refusal and retained provenance.
  Generated ledgers cover reassignment after surrender and each recovery
  reason, with and without a preceding transfer.

### Links

- Refs #4296
