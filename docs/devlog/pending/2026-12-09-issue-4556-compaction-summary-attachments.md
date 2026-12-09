## 2026-12-09 - Pair Claude compaction summaries across attachment records
<!-- devlog-id: 2026-12-09-issue-4556-compaction-summary-attachments -->

### Result

- claude_logical_record no longer treats attachment records as messages, so an
  auto-compaction boundary pairs with its isCompactSummary entry across the
  attachment records written between them. History rows, compact-order scans
  and the card preview now carry the summary text.

### Why / context

- Auto compactions are written as a boundary, several attachment records, then
  the summary; the first attachment ended the pairing and left the row with
  empty text. Manual compactions were unaffected.

### Evidence

- New history and card-preview tests failed before the change and pass after
  it; fmt, clippy, file-size audit and --local-fast ran for the PR.

### Links

- <https://github.com/sympoies/nils-cli/issues/4556>
