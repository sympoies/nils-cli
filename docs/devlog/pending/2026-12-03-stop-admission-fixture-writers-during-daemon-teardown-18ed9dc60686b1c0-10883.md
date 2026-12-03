## 2026-12-03 - Stop admission fixture writers during daemon teardown
<!-- devlog-id: 2026-12-03-stop-admission-fixture-writers-during-daemon-teardown-18ed9dc60686b1c0-10883 -->

### Result

- Admission daemon teardown drains bounded probes before stopping its fixture
  process group.

### Why / context

- A delayed fake tmux helper could outlive its daemon and recreate a lock
  during cleanup.

### Evidence

- A synchronized maintenance probe reproduced the original guard failure and
  passed with graceful draining.

### Links

- <https://github.com/sympoies/nils-cli/issues/4403>
