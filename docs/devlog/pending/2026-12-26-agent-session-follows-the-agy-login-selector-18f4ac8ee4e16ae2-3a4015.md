## 2026-12-26 - agent-session follows the agy login selector
<!-- devlog-id: 2026-12-26-agent-session-follows-the-agy-login-selector-18f4ac8ee4e16ae2-3a4015 -->

### Result

- Named launch and renewal now validate the access-only login selected by the
  session marker.

### Why / context

- Checking the other file can admit a worker whose selected login is missing or
  renewable.

### Evidence

- Isolated agy 1.6.4 file-open traces confirmed marker precedence with both
  files present and no fallback when the selected file was missing.

### Links

- Refs #5226
