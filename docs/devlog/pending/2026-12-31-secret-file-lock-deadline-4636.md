## 2026-12-31 - Bound the total wait for secret file locks
<!-- devlog-id: 2026-12-31-secret-file-lock-deadline-4636 -->

### Result

- Single and ordered multi-file acquisitions share one ten-second monotonic
  deadline per call. Each path still gets an immediate attempt.

### Why / context

- Late wakeups extended the wait for each lock, and each path restarted the
  retry count. The macOS sync test exceeded twenty seconds.

### Evidence

- Two simulated six-second waits reproduced the late acquisition. The fixed
  loop times out, drops the earlier guard and leaves the sync targets and
  timestamps untouched.

### Links

- <https://github.com/sympoies/nils-cli/pull/5615>
