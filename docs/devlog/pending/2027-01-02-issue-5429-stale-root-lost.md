## 2027-01-02 - Stale root-lost watcher events no longer degrade the activity stream
<!-- devlog-id: 2027-01-02-issue-5429-stale-root-lost -->

### Result

- A root-lost filesystem notification is only honored while the sessions root
  is actually missing. When a superseded watcher generation delivers a removal
  after the rearm already recreated the root, the event now falls through to
  the coalescing refresh path instead of degrading a healthy broker.

### Why / context

- Degradation is terminal until restart, so a stale event from the pre-rearm
  watcher generation killed a working stream under host load. This explained
  the intermittent sessions-root recreate test failure: the broker degraded
  after the test had committed to the transition branch, and the subscription
  then returned a degraded reset instead of the expected snapshot.

### Evidence

- A pre-fix boundary test reproduced the degrade on a recreated root with a
  full change queue and the same warning as the recorded failure. After the
  fix, the stale and genuine root-lost boundary tests and the root-loss
  rearm-failure regression all pass in the agent-session library test run.

### Links

- <https://github.com/sympoies/nils-cli/issues/5429>
