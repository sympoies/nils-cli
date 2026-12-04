## 2026-12-04 - Preserve path-only development dependencies in release bumps
<!-- devlog-id: 2026-12-04-release-bump-dev-dependencies -->

### Result

- Release preparation preserves self dependencies and path-only development
  dependencies.

### Why / context

- Avoid invalid versioned self dependencies during publication.

### Evidence

- Release bump fixture and publish-order audit.
