## 2026-12-13 - Restore Enter for multi-row Claude composer sends
<!-- devlog-id: 2026-12-13-restore-claude-multirow-enter -->

### Result

- Empty-admitted Claude sends press Enter for a multi-row composer again, as
  they did before 1.47.1. Multi-paragraph prompts and prompts ending in a
  newline or space are submitted instead of refused.

### Why / context

- The blocking multi-row proof added for #4553 refused every send whose joined
  read could not reproduce the paste exactly (blank continuation rows, trailing
  whitespace), so ordinary prompts were pasted but never submitted. Only the
  refusal is removed; the joined-input reader used by the guarded terminal-wrap
  recovery for #4599 is kept. #4553 is reopened.

### Evidence

- New guarded_send live-fixture cases (paragraph, trailing newline, trailing
  space) failed on the refusal and submit once with one Enter now.

### Links

- <https://github.com/sympoies/nils-cli/issues/4694>
- <https://github.com/sympoies/nils-cli/issues/4553>
