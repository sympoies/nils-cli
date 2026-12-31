## 2026-12-29 - Resume an exact agy conversation from a managed source or private archive
<!-- devlog-id: 2026-12-29-agy-exact-conversation-resume -->

### Result

- CLI start, versioned serve resume and archived History resume share the ACP
  load path and writer lock.

### Why / context

- agy admits simultaneous writers and does not persist model or mode. Check the
  exact launch home, workspace, transcript and stop evidence before loading,
  then publish only the verified binding.

### Evidence

- Synthetic bridge tests exercise one load, unchanged history through
  readiness, one follow-up turn, refused mismatches and racing starts.

### Links

- Refs #4925
