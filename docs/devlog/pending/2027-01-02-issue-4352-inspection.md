## 2027-01-02 - Revalidate GitHub review inspection reads without reusing decisions
<!-- devlog-id: 2027-01-02-issue-4352-inspection -->

### Result

- Revalidate base, publisher, review and integrity GETs on each managed
  inspection while keeping GraphQL and write gates fresh.

### Why / context

- Repeated inspections of unchanged review histories consumed a full
  primary-limit read for each report and reply page.
- Parallel inspections could miss a valid response or drop a save when
  workers competed for the same short lock. Readers now open atomically
  published entries without locking. Writers wait up to one second.

### Evidence

- Fake-provider tests compare request logs, audit outcomes and output bytes
  across repeated inspections and independent provider changes. Changing
  either the publisher actor ID or the App ID after a 304 must invalidate
  the assignment evidence even when the GraphQL ledger is unchanged.

### Links

- <https://github.com/sympoies/nils-cli/issues/4352>
