## 2026-12-28 - Keep renewable agy profiles intact when switching away from an access-only copy
<!-- devlog-id: 2026-12-28-agy-switch-keep-renewal-5226 -->

### Result

- An access-only login can still match a saved profile by identity. Switching
  profiles leaves a renewable saved file intact and restores its full login
  when selected again.

### Why / context

- Pulling a replica preserves identity while stripping renewal capability. A
  switch used to overwrite the same profile with that reduced copy.

### Evidence

- Synthetic pulls and switches reproduced the byte change in both original and
  unified layouts. Both tests now pass, including a subsequent renewable
  update.

### Links

- Refs #5226
