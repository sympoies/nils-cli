## 2026-12-05 - Coalesce serve tmux reads
<!-- devlog-id: 2026-12-05-serve-tmux-read-cache -->

### Result

- Serve shares a short-lived tmux inventory across list requests. Overlapping
  glance requests for one runtime can share a capture during a 15 ms intake
  window. Requests after dispatch use a new batch. The daemon allows up to
  four active glance probes across targets.
- Guarded writes, attach input and Claude account switches (including the
  queued drain) advance the cache generation. Input admission decides from the
  exact live pane identity alone, so a stale, failed or slow shared inventory
  never admits or refuses input. Automatic retitle continues to check current
  tmux state.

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
