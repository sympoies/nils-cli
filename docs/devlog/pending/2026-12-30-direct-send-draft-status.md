## 2026-12-30 - Report draft status after a refused terminal paste
<!-- devlog-id: 2026-12-30-direct-send-draft-status -->

### Result

- A direct Claude send that refuses before Enter checks for its literal paste
  and verifies cleanup. CLI errors after paste include `draft_status`. An
  indeterminate result warns against automatic resend, including when the
  prompt stays in place after both Enter presses.
- A direct send checks visible rows and the terminal's joined text before
  submitting a multi-row literal. Cleanup stops if the input changes and
  the cursor cannot prove ownership.

### Why / context

- The plain send checked for a collapsed paste marker after a failed submit
  read. An ordinary one-line prompt had no marker, so the send left it behind
  even when the next read could prove ownership.
- A failed recheck could still lead to Backspace when a combining mark
  prevented cursor counting. A second line could also bypass the single-row
  check and reach Enter.

### Evidence

- The unkeyed stdin fixture reproduced a retained prompt with one paste and
  zero Enter presses. It now verifies empty input after cleanup, preserves
  mixed human input and reports an ignored deletion as indeterminate.
- Before the repair, a changing-read fixture recorded Backspace, a second-line
  edit reached Enter and a stuck send omitted the draft status. The same run
  confirmed that long soft wraps submitted once.

### Links

- Refs #5018
