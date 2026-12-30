## 2026-12-30 - Drain live Codex completion before removing the test fixture
<!-- devlog-id: 2026-12-30-issue-5497-turn-teardown -->

### Result

- The turn-completion test uses the control fixture to keep session state alive
  through Tokio shutdown.

### Why / context

- The waiting phase is visible before authentication recovery reacquires the
  session lock. Releasing a paused completion after fixture removal recreated
  that lock even though the replay and contention assertions passed.

### Evidence

- The forced ordering failed twice on Linux before the fix and passed with the
  fixture. Both turn-outcome tests and 60 focused tempdir probe runs passed
  after removing the instrumentation.

### Links

- <https://github.com/sympoies/nils-cli/issues/5497>
