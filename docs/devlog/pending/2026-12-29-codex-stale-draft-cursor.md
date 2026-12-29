## 2026-12-29 - Verify the logical end of padded Codex drafts
<!-- devlog-id: 2026-12-29-codex-stale-draft-cursor -->

### Result

- Stale draft admission uses a matching cursor sample to count trailing spaces.
  Cleanup still checks the entire rendered row and proves the logical end
  before deleting.

### Why / context

- A shorter Codex draft can leave blank cells from the previous hint. Counting
  the cells as input made the cleanup endpoint unreachable.

### Evidence

- In a disposable 69×11 Codex CLI 0.180.0 pane, 20 typed bytes left a 24-cell
  row. The cursor stopped at column 22. With two typed spaces the same row
  ended at column 24.

### Links

- <https://github.com/sympoies/nils-cli/issues/5473#issuecomment-8176616297>
