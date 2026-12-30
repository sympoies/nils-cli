## 2026-12-30 - Verify unwritten agy turns in stored activity
<!-- devlog-id: 2026-12-30-agy-drain-stored-turn -->

### Result

- The drain-limit and worker retry tests check that the stored turn remains
  open without a result after the bridge reports lost records.

### Why / context

- Once the exit marker appears, the status view projects an open agy turn as
  failed. Reading that view made the assertions depend on exit timing.

### Evidence

- On macOS, waiting for the marker reproduced unknown instead of working in
  both tests. Both passed with the same wait after switching to activity.json.

### Links

- Refs #5576
