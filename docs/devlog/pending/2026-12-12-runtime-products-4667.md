## 2026-12-12 - Render declared runtime products and agy home prompts
<!-- devlog-id: 2026-12-12-runtime-products-4667 -->

### Result

- Codex and Claude kits can omit Hermes from both product manifests and the
  support matrix. The agy target renders only a home prompt.

### Why / context

- A stale link map must not authorize an undeclared product.

### Evidence

- CLI fixtures cover both kit shapes, refusal before writes and deterministic
  agy output.

### Links

- #4667
