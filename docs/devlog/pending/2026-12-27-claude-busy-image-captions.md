## 2026-12-27 - Confirm busy Claude image captions from the queue
<!-- devlog-id: 2026-12-27-claude-busy-image-captions -->

### Result

- Use the image count and caption digest to match a fresh queue record during
  dispatch and receipt lookup.

### Why / context

- A wrapped caption can leave the composer showing neither one row nor a paste
  marker. Its queue entry contains labels in place of paths.

### Evidence

- The wrapped enqueue and late attachment regressions returned unknown before
  the change.

### Links

- <https://github.com/sympoies/nils-cli/issues/5337>
