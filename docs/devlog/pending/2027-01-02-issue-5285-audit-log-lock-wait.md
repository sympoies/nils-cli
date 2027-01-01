## 2027-01-02 - Audit-log concurrency test no longer depends on lock wait time
<!-- devlog-id: 2027-01-02-issue-5285-audit-log-lock-wait -->

### Result

- The nils-common audit-log concurrency test retries a lock wait that timed
  out, keeps 32 rotated files instead of 200, and joins every writer before its
  directory is removed. Production code is unchanged.

### Why / context

- The lock is polled, so a writer that loops on it usually takes it again
  before the waiting writers wake up. On an idle macOS host one writer waited
  75 to 105 ms of a run of about 115 ms. With 20 ms added to each critical
  section the run took 41 s, like the failed CI runs, and the longest wait was
  8.3 s. That a wait passed the 30 s budget in CI for the same reason is
  inferred.
- Walking 200 rotated names was a small part: 32 names saved about 10 ms.
- Production writers append once and do not loop. With 20 ms in each critical
  section, 32 writers at the same moment waited at most 0.87 s, within the 1 s
  limit; 128 writers did not fit.

### Evidence

- On macOS the new test passed 500 of 500 runs, longest 0.268 s. With the lock
  held from outside for 32 s, the old test failed with TimedOut and the new one
  passed. With try_lock changed to always succeed, the new test failed in 50 of
  50 runs.

### Links

- <https://github.com/sympoies/nils-cli/issues/5285>
