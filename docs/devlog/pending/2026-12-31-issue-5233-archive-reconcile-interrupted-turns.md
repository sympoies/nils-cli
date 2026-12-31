## 2026-12-31 - Restore cancelled stop_reason for interrupted turns in archive reconcile and import (#5233)
<!-- devlog-id: 2026-12-31-issue-5233-archive-reconcile-interrupted-turns -->

### Result

- Archive import and reconcile restore `stop_reason: cancelled` for Claude
  and Codex interruptions. They keep the last text or write an empty final
  when the interruption came before any text.
- Claude still excludes prompts starting with the interrupt prefix. Only
  exact markers without a human source and with an absent or matching
  prompt ID cancel an active turn.

### Why / context

- Recovery lost the cancellation recorded by live capture. Treating a
  missing active ID as a wildcard also cancelled completed answers when a
  marker belonged to a different turn.

### Evidence

- Both markers incorrectly cancelled an ID-less completed answer in import
  and reconcile at `97ff893a`. The regression now preserves `end_turn` on
  first import and replay.
- Across 34 comparisons with `9a489883`, completed turns and non-cancelling
  marker cases produced byte-identical archives.

### Links

- Issue: <https://github.com/sympoies/nils-cli/issues/5233>
