## 2026-12-30 - Report draft status after a refused terminal paste
<!-- devlog-id: 2026-12-30-direct-send-draft-status -->

### Result

- A direct Claude send that refuses before Enter checks for its literal paste
  and verifies cleanup. CLI errors after paste include `draft_status`. An
  indeterminate result warns against automatic resend.

### Why / context

- The plain send checked for a collapsed paste marker after a failed submit
  read. An ordinary one-line prompt had no marker, so the send left it behind
  even when the next read could prove ownership.

### Evidence

- The unkeyed stdin fixture reproduced a retained prompt with one paste and
  zero Enter presses. It now verifies empty input after cleanup, preserves
  mixed human input and reports an ignored deletion as indeterminate.

### Links

- Refs #5018
