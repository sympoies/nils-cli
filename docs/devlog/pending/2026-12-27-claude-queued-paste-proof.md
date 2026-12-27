## 2026-12-27 - Match exact wrapped Claude queue pastes
<!-- devlog-id: 2026-12-27-claude-queued-paste-proof -->

### Result

- Compare the full inner text of a single queued paste at acknowledgement and
  lookup.

### Why / context

- Both tags carry the same ID. The two framing newlines are separate from the
  prompt bytes.

### Evidence

- Synthetic tests rebuilt from the recorded queue shape reproduced an unknown
  receipt for 141 lines and a missed late attachment.

### Links

- <https://github.com/sympoies/nils-cli/issues/5287#issuecomment-8098746470>
