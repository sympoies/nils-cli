## 2026-12-17 - Devlog check refuses TODO and empty Evidence before merge
<!-- devlog-id: 2026-12-17-issue-4322-devlog-evidence-gate -->

### Result

- devlog check (plain and --fragments-only) reports invalid-fragment (exit 65)
  for a pending fragment whose Evidence section is empty or carries only the
  TODO placeholder; fold, search and index refuse it as well.
- Two correction entries restore the real validation for the v1.46.4 fold
  entries that carried the placeholder.

### Why / context

- The v1.46.4 release fold carried two - TODO Evidence placeholders into the
  month history (#4322): new renders TODO for an empty required section, and
  nothing refused the placeholder before merge.
- Merged fragments and month entries are immutable, so the backfill is
  correction entries and the enforcement lives in fragment loading, where every
  reader sees it.

### Evidence

- New integration test check_and_fold_refuse_placeholder_evidence_fragments was
  red before the change (check exited 0 on the placeholder fragments) and green
  after; the full cargo test -p nils-devlog suite passes (149 tests).
- bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast passes.

### Links

- <https://github.com/sympoies/nils-cli/issues/4322>
- <https://github.com/sympoies/nils-cli/pull/4321>
