## 2026-12-10 - Bind the post-clear prompt behind the clear command row
<!-- devlog-id: 2026-12-10-issue-4560-clear-card-live-binding -->

### Result

- The prompt sent by clear with an initial prompt file is now a notice row in a
  real Claude conversation, where the /clear command row comes first; before,
  history and previews kept it a user row.
- A prompt file ending in a newline now matches its row: surrounding whitespace
  is trimmed before the prompt is sent, and that trimmed text is what both
  receipts digest.

### Why / context

- Live acceptance on #4560 failed: the binder only considered the
  conversation's first user row, which was the /clear runtime command, and the
  receipt digested the raw file bytes while the provider records the trimmed
  prompt.

### Evidence

- History test with the Claude post-clear head (caveat, /clear command,
  local-command record, card) in forward, latest and one-row older paging and
  previews; session-card tracker test with the same head; clear admission test
  with a newline-terminated prompt file.

### Links

- <https://github.com/sympoies/nils-cli/issues/4560>
