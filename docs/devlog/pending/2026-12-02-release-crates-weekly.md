## 2026-12-02 - Publish eligible crates after releases
<!-- devlog-id: 2026-12-02-release-crates-weekly -->

### Result

- Publish workspace crates after a release when the configured interval
  permits, with partial retry support.

### Why / context

- Keep crates.io releases current without publishing on every release.

### Evidence

- Fake-registry publication and release workflow contract tests passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/4349>
