## 2027-01-02 - agy deletion tests no longer depend on the caller's bus address or umask
<!-- devlog-id: 2027-01-02-agy-harness-user-bus-5705 -->

### Result

- The agy test harness passes tmux the user bus found in the caller's runtime
  directory, or in `/run/user/<uid>` when none is set, and creates its settings
  directories with mode 0700. Production teardown and admission checks are
  unchanged.

### Why / context

- tmux falls back to the bus in XDG_RUNTIME_DIR when DBUS_SESSION_BUS_ADDRESS
  is unset. The harness replaces that directory, so without an address tmux
  could not ask for a pane scope and left the pane in the caller's cgroup.
  Deletion requires a separate scope and refused with
  runtime-identity-unavailable. Five delete-idle tests failed this way, not
  only the reported one. #4612 was the same cause in the isolation guard.
- The agy bridge starts its provider without DBUS_SESSION_BUS_ADDRESS and
  without XDG_RUNTIME_DIR. A first fix that relied on XDG_RUNTIME_DIR passed CI
  and still failed in that environment.

### Evidence

- Without a bus address, 5 of 11 delete-idle tests failed before the change and
  11 of 11 passed after it. The reported test passed 10 of 10 without a bus
  address, 10 of 10 with only HOME and PATH set, 10 of 10 in a user service
  with umask 0002, and 10 of 10 from a shell inside an agy session.

### Links

- <https://github.com/sympoies/nils-cli/issues/5705>
