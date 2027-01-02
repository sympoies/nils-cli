## 2027-01-02 - Revalidate GitHub review inspection reads without reusing decisions
<!-- devlog-id: 2027-01-02-issue-4352-inspection -->

### Result

- Revalidate the base, review evidence and integrity GETs on each managed
  inspection while keeping GraphQL and write gates fresh.

### Why / context

- Repeated inspections of unchanged review histories consumed a full
  primary-limit read for each report and reply page.

### Evidence

- Fake-provider tests compare request logs, audit outcomes and output bytes
  across repeated inspections and independent provider changes.

### Links

- <https://github.com/sympoies/nils-cli/issues/4352>
