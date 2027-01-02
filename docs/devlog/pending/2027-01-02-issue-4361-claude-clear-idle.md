## 2027-01-02 - Retain Claude Stop evidence across idle notifications
<!-- devlog-id: 2027-01-02-issue-4361-claude-clear-idle -->

### Result

- A waiting clear can verify unmatched tool calls after a matching idle_prompt
  completed a stopped Claude turn.

### Why / context

- The notification consumed the pending Stop before the sampler ran. A revision
  marker preserves the qualifying Stop while a later exact native idle
  observation supplies tool closure.

### Evidence

- The ordering timed out with provider-tool-pending on main and cleared once
  after the repair. Synthetic histories of 271 and 936,700,175 bytes each
  cleared with three stub listings and no transcript reads on Linux.

### Links

- <https://github.com/sympoies/nils-cli/issues/4361>
