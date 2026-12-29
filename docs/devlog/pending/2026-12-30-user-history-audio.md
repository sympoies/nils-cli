## 2026-12-30 - Play session-owned audio from user history
<!-- devlog-id: 2026-12-30-user-history-audio -->

### Result

- User history rows list audio references and the authenticated audio route
  returns the original bytes for verified attachments.

### Why / context

- A path in prompt text alone cannot prove ownership. The daemon checks the
  existing session binding and file identity on every read. Shared bridge files
  stay unavailable.

### Evidence

- Synthetic attachment and history route tests exercised bearer authentication,
  exact Ogg playback, cross-session refusal and the size check before reading.

### Links

- Refs #4833
