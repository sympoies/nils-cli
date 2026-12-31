## 2026-12-30 - Keep the conversation switch reason during Claude auth recovery
<!-- devlog-id: 2026-12-30-issue-5469-claude-recovery-reason -->

### Result

- When idle admission returns an unknown status, recovery checks whether the
  provider shows another conversation. A confirmed switch keeps the runtime
  quarantined with the reason conversation-switch-unfollowed.

### Why / context

- The composer identity guard can refuse a switched conversation before the
  relaunch check runs. The shared idle guard reports that refusal as unknown.

### Evidence

- On Linux the existing recovery test first reported unknown. After the change
  it preserved the running session, reported the switch and resumed after the
  provider returned to the bound conversation.

### Links

- <https://github.com/sympoies/nils-cli/pull/5581>
