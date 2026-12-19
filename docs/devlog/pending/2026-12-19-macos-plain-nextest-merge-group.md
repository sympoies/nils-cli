## 2026-12-19 - ordinary merge groups run plain macOS nextest
<!-- devlog-id: 2026-12-19-macos-plain-nextest-merge-group -->

### Result

- Ordinary merge groups run both macOS partitions with plain `cargo nextest`
  and restore a separate `nextest` rust-cache key. The same job's Clippy step
  shares that cache's `target/debug`.
- Release candidates, nightly, manual and `v*` tag runs keep the instrumented
  `llvm-cov` partitions, the `llvm-cov` cache key and the 85% floor in
  `test_macos`.
- A new `macos_plain_cache` job saves the `nextest` key from hosted `main`
  nightly and manual runs. It is not part of the gate.
- `NILS_CLI_NEXTEST_PARTITION` now also accepts `NILS_CLI_TEST_RUNNER=nextest`.
  `NILS_CLI_SKIP_PARTITION_REPORT` is removed: its only user was the ordinary
  merge group.

### Why / context

- Ordinary groups enforced no floor on macOS but still paid for instrumented
  builds and profile writes, and restored a cache that plain Clippy could not
  reuse.

### Evidence

- Fixture test for the plain partition failed before the script change and
  passes after. Workflow contract tests pin the runner and cache-key
  expressions, the warmer's main-only scope and the nightly tracker wiring.

### Links

- sympoies/nils-cli#4875

### Follow-ups

- Proposal B (seat-aware runner choice) is decided separately on #4875.
