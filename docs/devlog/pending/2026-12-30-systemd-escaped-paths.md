## 2026-12-30 - forge-cli: accept systemd-escaped paths in test change preview
<!-- devlog-id: 2026-12-30-systemd-escaped-paths -->

### Result

- valid_path now admits well-formed \xHH escapes while rejecting bare or
  ambiguous backslashes; preview and handoff handle mount-unit deletions
  alongside deleted tests

### Why / context

- A tracked file named `units/opt-example\x2ddata.mount` (one literal
  backslash) deleted alongside a test made the whole test change preview
  fail with `test_changes_limit_exceeded`, because `valid_path` rejected
  every backslash before any finding was reported.

### Evidence

- `cargo test -p nils-forge-cli --lib provenance_tests` — 21 passed,
  including escaped mount-unit deletion alongside a deleted test and
  rejection of ambiguous backslash declarations.
- `bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast` — passed
  (2822 tests).
