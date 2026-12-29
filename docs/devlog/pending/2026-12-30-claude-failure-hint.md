## 2026-12-30 - Recognize the Claude authentication hint under the cursor
<!-- devlog-id: 2026-12-30-claude-failure-hint -->

### Result

- Re-verify can restart an idle Claude session showing the native failure hint
  with an empty input box.

### Why / context

- The terminal draws the first letter in reverse video and the rest in dim
  text. The draft guard now recognizes that exact rendering.

### Evidence

- The offline guest resumed the same conversation and answered a fresh prompt.
  Focused tests preserve typed drafts and Codex behavior.

### Links

- Refs #5505
- Refs #2954
