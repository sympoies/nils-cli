## 2026-12-03 - Stop admission fixture writers during daemon teardown
<!-- devlog-id: 2026-12-03-stop-admission-fixture-writers-during-daemon-teardown-18ed9dc60686b1c0-10883 -->

### Result

- Admission daemon teardown stops its fixture process group before removing
  temporary state.

### Why / context

- A delayed fake tmux helper could outlive its daemon and recreate a lock
  during cleanup.

### Evidence

- The delayed writer regression failed before the fix and passed with the
  shared daemon guard.

### Links

- <https://github.com/sympoies/nils-cli/issues/4403>
