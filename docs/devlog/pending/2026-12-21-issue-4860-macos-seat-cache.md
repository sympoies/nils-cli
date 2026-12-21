## 2026-12-21 - CI: keep a seat-local Cargo build cache
<!-- devlog-id: 2026-12-21-issue-4860-macos-seat-cache -->

### Result

- Trusted macOS partitions can reuse Cargo dependencies and build output across
  disposable job homes within a 30 GiB cache retained on the seat.

### Why / context

- Hosted rust-cache archives could not warm the seat consistently across the
  different runner environments. The host provisioning boundary keeps the local
  cache out of pull request jobs and the hosted cache service.

### Evidence

- The cache contract reproduces a missing setup step on the base, then checks
  cold and warm keys, event routing, cap eviction, and the offline wipe.
  Delivery contracts and actionlint pass.

### Links

- <https://github.com/sympoies/nils-cli/issues/4860>
