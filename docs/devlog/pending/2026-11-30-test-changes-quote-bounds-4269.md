## 2026-11-30 - forge-cli test-changes errors bound and sanitize quoted lines
<!-- devlog-id: 2026-11-30-test-changes-quote-bounds-4269 -->

### Result

- The test_changes_undeclared diagnostic now echoes at most 5 rejected ## Test
  changes lines, each truncated to 120 characters with control characters
  escaped to visible form, plus a count of the omitted lines; the
  accepted-forms text now names the empty section, the standalone `None.`,
  declared rows and the `- allow <path> | <kind> | <reason>` form.
- Which declarations are accepted is unchanged.

### Why / context

- Review follow-ups to #4257 (#4269): an unbounded rejected section could flood
  the error, and raw control characters from the PR body reached the terminal
  and the JSON payload.

### Evidence

- Tier A test-first: three focused tests in
  `crates/forge-cli/src/ops/pr_review_handoff/test_integrity/declaration_tests.rs`
  recorded red before the fix and green after; retained
  `test-first-evidence` record (init, bind-baseline, record-failing,
  record-impact, record-final).
- `cargo test -p nils-forge-cli --lib declaration_tests`: 5 passed.
- `bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast`: local-fast
  package checks passed (1 package).
- `bash scripts/ci/markdownlint-audit.sh --strict`: success, 267 files.
