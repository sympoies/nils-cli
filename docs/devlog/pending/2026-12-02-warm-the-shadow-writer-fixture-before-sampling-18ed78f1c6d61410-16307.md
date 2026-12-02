## 2026-12-02 - Warm the shadow writer fixture before sampling
<!-- devlog-id: 2026-12-02-warm-the-shadow-writer-fixture-before-sampling-18ed78f1c6d61410-16307 -->

### Result

- The shadow writer test initializes its fake tmux before timed observation.

### Why / context

- macOS first-execution overhead can exhaust the observer deadline before the
  fixture emits the interrupt marker.

### Evidence

- The assertion failed with an observer timeout under parallel load; the warmed
  fixture passed ten focused macOS runs.

### Links

- <https://github.com/sympoies/nils-cli/issues/4374>
