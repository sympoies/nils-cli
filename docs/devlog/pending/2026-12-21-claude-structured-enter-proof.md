## 2026-12-21 - Require Claude composer proof before structured Enter
<!-- devlog-id: 2026-12-21-claude-structured-enter-proof -->

### Result

- Structured Claude sends withhold Enter on missing or ambiguous composer
  evidence and require provider acknowledgement before recording delivery.

### Why / context

- An empty composer proves admission only. A capture failure can hide an owner
  edit, and a cleared composer does not prove provider acceptance.

### Evidence

- Fake-tmux integration regressions reproduced both failures before the repair
  and passed afterward.

### Links

- <https://github.com/sympoies/nils-cli/pull/5025>
