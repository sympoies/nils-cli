## 2026-12-03 - Stop admission fixture writers during daemon teardown
<!-- devlog-id: 2026-12-03-stop-admission-fixture-writers-during-daemon-teardown-18ed9dc60686b1c0-10883 -->

### Result

- Admission daemon teardown gives tmux probes time to finish, then terminates
  the daemon group and any active fake tmux groups still holding writer leases.

### Why / context

- A delayed fake tmux helper could outlive its daemon and recreate a lock
  during cleanup.

### Evidence

- Synchronized regressions cover startup helpers, graceful draining after SIGINT,
  and forced cleanup when the daemon ignores SIGINT.

### Links

- <https://github.com/sympoies/nils-cli/issues/4403>
