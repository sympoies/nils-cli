## 2027-01-02 - Limit unasserted identity warnings to declared hosts
<!-- devlog-id: 2027-01-02-unasserted-host-coverage -->

### Result

- An uncovered remote no longer consumes the process warning or its caller
  audit window. Deny still refuses it.

### Why / context

- A provider declaration identifies GitLab but does not assign a profile. A
  warning on an unrelated host suggested a principal was required there.

### Evidence

- The unmatched GitLab issue read emitted one warning before the fix. A Git
  fetch preparation also claimed the audit window before the covered host ran.

### Links

- Refs #4902
