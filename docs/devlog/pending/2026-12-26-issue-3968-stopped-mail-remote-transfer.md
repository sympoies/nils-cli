## 2026-12-26 - Unread mail can move to a successor on another machine
<!-- devlog-id: 2026-12-26-issue-3968-stopped-mail-remote-transfer -->

### Result

- `message transfer --to-machine` now queues a stopped session's unread mail in
  the federation journal instead of refusing another machine
- The daemon delivers it as `agent-session.remote-transfer.v1`, and a rerun
  marks the source `transferred` once a persisted receipt exists

### Why / context

- A successor often runs on another machine, and `message forward` cannot help
  after the source has stopped
- The operator command holds no relay credential, so the daemon delivers and
  repeats the stopped proof before each attempt
- An unconfirmed delivery replays the same envelope, so a retry cannot add a
  second copy at the destination

### Evidence

- Tests with two daemons and a fixture relay failed before the change and pass
  with it; no deployed relay was tested

### Links

- <https://github.com/sympoies/nils-cli/issues/3968>
