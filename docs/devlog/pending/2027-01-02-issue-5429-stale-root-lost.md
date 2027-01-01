## 2027-01-02 - Superseded watchers no longer degrade the activity stream
<!-- devlog-id: 2027-01-02-issue-5429-stale-root-lost -->

### Result

- Every activity watcher now belongs to a generation, and a rearm supersedes
  the earlier ones. Events from a superseded watcher are dropped, so its late
  sessions-root removal can neither queue a root loss nor degrade the broker.
- A root removal from the current watcher still rearms the watch, even when the
  root already exists again. If it cannot be queued, the broker still degrades.

### Why / context

- Degradation is terminal until restart. A removal that arrives after the rearm
  while the capacity-one change queue is full would end a working stream. This
  matches the assertion and warning kept from the intermittent sessions-root
  recreate test failure.
- Whether the root exists at callback time is not a usable signal. A root that
  was recreated before the current watcher's callback ran looks healthy, but
  that watcher is still attached to the deleted directory, so the stream would
  fall back to the 15-second shadow refresh.

### Evidence

- Boundary tests failed first for both halves: a superseded removal degraded
  the broker under the old rule, and a current removal with the root present
  did not rearm under an existence check.
- The full race was not reproduced. In 130 traced runs of the recreate test on
  Linux, 100 of them under CPU load, the inotify backend delivered exactly one
  root removal per run. The FSEvents backend can report one root deletion more
  than once, but this was only read in its source, not observed.

### Links

- <https://github.com/sympoies/nils-cli/issues/5429>
