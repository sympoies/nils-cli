## 2026-12-05 - Coalesce serve tmux reads
<!-- devlog-id: 2026-12-05-serve-tmux-read-cache -->

### Result

- Serve shares a short-lived tmux inventory across list requests. Overlapping
  glance requests share one bounded observation of the exact current pane.
- Guarded writes advance the cache generation. Prompt admission and automatic
  retitle continue to check current tmux identity and state.

### Why / context

- Dashboard polling spawned tmux for each read. Coalescing reduces launches
  while exact pane observations distinguish same-name replacements.

### Evidence

- Twelve concurrent slow list requests across two sessions went from 36
  synthetic tmux invocations to one. Twelve overlapping glance reads of one
  pane share one invocation.
- An isolated tmux server returned a replacement pane within the same second.
  Glance response data matched the one-shot projection for the same state.

### Links

- <https://github.com/sympoies/nils-cli/issues/4471>
