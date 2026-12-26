## 2026-12-26 - A pending provider event before the paste no longer leaves a Claude prompt unknown
<!-- devlog-id: 2026-12-26-issue-5271-pre-paste-pending-event -->

### Result

- A structured prompt that fails before the tmux paste is refused as not sent.
  A pending provider event there is retried for up to 5 seconds without the
  session record lock.

### Why / context

- The may-have-pasted mark was set before the delivery's own admission and
  evidence steps, so a failure in any of them looked like a possible paste and
  no later check could resolve it.

### Evidence

- Prompt route tests in claude_provider_event_wait, red on the unfixed code
  before the change.

### Links

- <https://github.com/sympoies/nils-cli/issues/5271>
