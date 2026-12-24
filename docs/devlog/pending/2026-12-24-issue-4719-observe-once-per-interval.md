## 2026-12-24 - Observe a session once per interval for all session lists
<!-- devlog-id: 2026-12-24-issue-4719-observe-once-per-interval -->

### Result

- Session-list requests share one observation pace. An unchanged session is
  read through tmux again after 5 seconds, or after 2 seconds when it is idle
  and the list has no `idle_ready_boundary` for it.
- A changed turn state or incarnation is observed at the next list request. A
  probe that could not run, for example because the record lock was busy, does
  not count.

### Why / context

- Nearly every list request started a batch, so more clients caused more tmux
  processes for sessions that had not changed.
- A draft can now show in the list up to 5 seconds late. The guarded send still
  reads everything again and refuses an outdated boundary.

### Evidence

- Before the change, at least 21 list requests within one interval read an
  unchanged session six times. Now they read it once.
- Tests also cover both intervals, a new turn, a busy record lock, ten due
  sessions in batches of four, and an outdated boundary at the send.

### Links

- <https://github.com/sympoies/nils-cli/issues/4719>
