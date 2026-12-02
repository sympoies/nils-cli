## 2026-12-03 - Read managed agy transcripts through history
<!-- devlog-id: 2026-12-03-agy-transcript-read-4396 -->

### Result

- Project bound agy requests and replies into the existing message pages.

### Why / context

- Key rows by file offset because a provider step index can repeat. Validate
  transcript continuity before resuming a page.

### Evidence

- Synthetic HTTP history tests exercise paging, identity, path, incomplete
  rows, replacement, truncation and privacy.
- The disposable real-agy transcript smoke is pending post-merge acceptance.

### Links

- <https://github.com/sympoies/nils-cli/issues/4396>
