## 2026-12-30 - Prioritize recent history across roots
<!-- devlog-id: 2026-12-30-issue-5466-recent-history -->

### Result

- History visits recent date and project directories first and inspects
  discovered transcripts by newest modification time across roots.

### Why / context

- Page sorting cannot recover an unvisited file. A recently appended transcript
  in an old directory may still be missed when the shared limits interrupt
  discovery.

### Evidence

- The later-root regression failed before the change. All 153 selected history
  and preview I/O tests passed after the change.

### Links

- <https://github.com/sympoies/nils-cli/issues/5466>
