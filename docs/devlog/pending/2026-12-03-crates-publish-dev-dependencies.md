## 2026-12-03 - Guard crates.io publication order
<!-- devlog-id: 2026-12-03-crates-publish-dev-dependencies -->

### Result

- Made the common crate self dev-dependency path-only and checked publish order
  on pull requests.

### Why / context

- Versioned self dev-dependencies require a registry version before the crate
  can be published.

### Evidence

- The publish-order fixture rejects a versioned self dev-dependency and the
  workspace audit passes.

### Links

- <https://github.com/sympoies/nils-cli/issues/4433>
