## 2026-12-10 - Show the post-clear initial prompt as a notice row
<!-- devlog-id: 2026-12-10-issue-4560-clear-card-notice-row -->

### Result

- The prompt sent by clear with an initial prompt file now projects as a notice
  row in history pages, the live transcript and session previews, instead of a
  user message. Claude and Codex are both covered.
- Typed text identical to the prompt stays a user message.

### Why / context

- Clear writes a private receipt with the provider conversation id, byte length
  and SHA-256 before pasting and removes it if the paste fails; projections
  bind only the first user row of the conversation (provider context frames
  aside) to it. A session-card tracker opened before the receipt existed
  reopens when it appears. No text matching and no change to the runtime input.

### Evidence

- History, session-card tracker and clear admission tests cover Claude plain
  and pasted forms and Codex, forward, latest and one-row paging, cold and live
  tails, echoes, and identical text without a receipt.

### Links

- <https://github.com/sympoies/nils-cli/issues/4560>
