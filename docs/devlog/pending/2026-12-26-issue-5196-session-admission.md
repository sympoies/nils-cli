## 2026-12-26 - Reserve session capacity before slow initialization
<!-- devlog-id: 2026-12-26-issue-5196-session-admission -->

### Result

- Fresh creators release the global admission lock after creating the session
  directory under its lifecycle lock. Occupancy already counts the reservation
  before the first record exists.

### Why / context

- The separate admission and mailbox locks share an error code. Holding
  admission across journal, record and activity syncs left another creator
  unable to observe full capacity.

### Evidence

- With a 360 ms delay on six syncs, the two admission races held the lock for
  2.20 and 2.17 seconds on the baseline. A directory barrier independently
  reproduced the incorrect refusal.

### Links

- <https://github.com/sympoies/nils-cli/issues/5196>
