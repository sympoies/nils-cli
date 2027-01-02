## 2027-01-03 - Require the protection grant for branch rule updates
<!-- devlog-id: 2027-01-03-require-the-protection-grant-for-branch-rule-updates-18f71015ca90abb1-2debbd -->

### Result

- Authorize the pinned update as protection_write. Keep quota probes, preview
  and verification under api_read.

### Why / context

- The branch rule mutation sends a generated GraphQL file, so the ordinary
  inline document classifier cannot identify the operation.

### Evidence

- A fixture reproduced an update under ordinary write access. Parallel
  principals check the selected actor and the operation on each audit row.

### Links

- Refs #2940
