## 2026-12-30 - Create private lifecycle directories atomically
<!-- devlog-id: 2026-12-30-atomic-private-journals -->

### Result

- New journal and operation directories start with mode 0700. Existing
  directories still have to pass the original trust checks.

### Why / context

- Two concurrent first writers could both fail admission when one observed a
  directory before its permissions were restricted.

### Evidence

- Concurrent first-creator and existing-mode regression tests in the lifecycle
  suite

### Links

- Refs #5550
