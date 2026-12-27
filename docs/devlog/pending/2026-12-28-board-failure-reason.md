## 2026-12-28 - Board view spec allows optional machine failure reason
<!-- devlog-id: 2026-12-28-board-failure-reason -->

### Result

- View section of session-board-v1.md now allows optional failure on
  unavailable machines with class, status, and since rules.
- Existing board text-render test covers an unavailable machine carrying
  failure without production changes.

### Why / context

- The aggregator may report why its last read of a machine failed; the
  View section still described the unavailable-machine projection as
  exactly three members, contradicting that optional member.

### Evidence

- Refs #5161

### Links

- <https://github.com/sympoies/nils-cli/issues/5161>
