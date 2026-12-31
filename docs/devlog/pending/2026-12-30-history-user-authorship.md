## 2026-12-30 - Expose authorship on user history rows and text parts
<!-- devlog-id: 2026-12-30-history-user-authorship -->

### Result

- History responses distinguish person, added, mixed and unknown text without
  changing prompt admission or row classes.

### Why / context

- A user envelope can contain provider context alongside typed text.
  Classifying original blocks before truncation keeps row attribution
  independent of the requested parts and preserves it when uploads split a
  block.

### Evidence

- Synthetic HTTP history tests cover provider metadata, mixed source blocks,
  paging, part limits and upload reconstruction. Refs #5096.
