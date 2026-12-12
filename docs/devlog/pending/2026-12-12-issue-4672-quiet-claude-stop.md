## 2026-12-12 - Resolve quiet Claude Stop hook continuations
<!-- devlog-id: 2026-12-12-issue-4672-quiet-claude-stop -->

### Result

- A Claude Stop with no open work can project inferred Waiting after five
  minutes and admit guarded wake and clear.

### Why / context

- A final Stop after a blocking hook carries the active marker even when the
  continuation ends and no idle notification follows.

### Evidence

- The blocking-hook continuation fixture first returned Unknown at 300 seconds.
  Focused fixtures verified the Waiting diagnostic, one mailbox wake, guarded
  clear, and refusal with an unmatched tool call.

### Links

- <https://github.com/sympoies/nils-cli/issues/4672>
