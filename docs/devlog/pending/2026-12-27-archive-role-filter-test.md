## 2026-12-27 - Separated archive role filtering from the hook deadline
<!-- devlog-id: 2026-12-27-archive-role-filter-test -->

### Result

- Archive integration fixtures can wait for the debug CLI writer before reading
  the month, spool and turn file. The slow and blocked storage probes keep the
  150 ms production deadline.

### Why / context

- A missing month row at hook exit does not establish data loss. The writer
  saves the spool receipt before it opens the month.

### Evidence

- Delaying the second month write by 200 ms on the original fixture left one
  archived row and one spooled row. Reconcile drained that receipt and the role
  assertion passed.

### Links

- Refs #5368
