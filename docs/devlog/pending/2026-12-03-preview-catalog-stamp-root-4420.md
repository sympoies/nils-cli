## 2026-12-03 - Bound catalog stamps to provider history roots
<!-- devlog-id: 2026-12-03-preview-catalog-stamp-root-4420 -->

### Result

- Limit incremental catalog directory stamps to the configured provider root
  and retain directory identity for refresh.

### Why / context

- Enumerating a busy ancestor outside History marked the entire catalog scan as
  truncated and could suppress previews for later configured sources.

### Evidence

- The new synthetic busy-ancestor regression failed before the fix. Afterward
  it passed, the unchanged preview parity test passed under the busy temp root,
  and the real CLI returned the expected history rows.

### Links

- <https://github.com/sympoies/nils-cli/issues/4420>
