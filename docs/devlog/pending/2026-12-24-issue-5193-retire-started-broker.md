## 2026-12-24 - Retire a normally started session after its tmux server is lost
<!-- devlog-id: 2026-12-24-issue-5193-retire-started-broker -->

### Result

- `broker retire-stopped` can retire a session that started normally and lost
  its tmux server. `resume` then starts the next generation of the same
  conversation.

### Why / context

- A normal start registers `heartbeat_epoch: 0` and later beats reach only the
  heartbeat file. The `heartbeat-stale` proof refused 0 before it read that
  file. For 0, the age of the trusted file now decides, and a missing file
  refuses.
- The earlier tests wrote a non-zero registry value by hand, so they did not
  cover the state that a start leaves.

### Evidence

- A test registers the broker through the launch path. It failed on
  `heartbeat-stale` before the change, and passes through retirement and resume
  after it.

### Links

- <https://github.com/sympoies/nils-cli/issues/5193>
