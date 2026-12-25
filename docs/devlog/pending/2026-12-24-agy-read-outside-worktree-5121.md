## 2026-12-24 - Approve agy file reads outside the worktree
<!-- devlog-id: 2026-12-24-agy-read-outside-worktree-5121 -->

### Result

- The agy bridge approves a `read_file` request for an absolute path outside
  the workspace, and the turn continues. The audit row has the reason
  `autonomous-read` and the tool kind `read`.
- Only the recorded input fields are accepted. The design document lists the
  other agy tools that can ask, with the present answer for each.

### Why / context

- The bridge refused the request as `unexpected-input`, and agy ends its turn
  after a refusal. Dispatched authors stopped with no visible reason.
- The read has no path limit: an approved command can already read the same
  files.

### Evidence

- The request shapes come from disposable agy 1.6.4 sessions with synthetic
  files.

### Links

- <https://github.com/sympoies/nils-cli/issues/5121>
