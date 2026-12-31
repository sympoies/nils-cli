## 2026-12-31 - Distinguish incomplete Linux survivor inventories
<!-- devlog-id: 2026-12-31-linux-survivor-inventory -->

### Result

- The Linux diagnostic uses verified PID and executable names, identifies
  detached members against a verified pane session, and marks incomplete scans.

### Why / context

- A missing membership file previously produced the same message as an empty
  visible list. The inventory reuses the bounded scan and shared daemon proof
  while leaving lifecycle decisions with the runtime probe.

### Evidence

- The unreadable scope regression failed before the change. Seven focused
  Nextest cases passed, including nested processes, redaction, identity
  mismatches and shared Codex daemons.

### Links

- Refs #4439
