## 2026-12-11 - Test isolation guard forwards the user-manager bus and names failing tests
<!-- devlog-id: 2026-12-11-env-guard-user-bus-4612 -->

### Result

- The guard passes DBUS_SESSION_BUS_ADDRESS through when the caller sets it, so
  the agy resume tests can stop a managed tmux runtime inside a transient scope
  as in the normal test job.
- A failing selection now prints the names of its failing tests in the gate
  log; other test output stays out of it.

### Why / context

- The full-validation isolation guard failed for nils-agent-session lib with
  only an exit code: env -i dropped the bus address that the CI environment
  provides, leaving the tmux server in the test cgroup and the stop path
  without a runtime identity (#4612).

### Evidence

- scripts/ci/tests/test-env-isolation-guard.test.sh covers both changes; the
  guard run for nils-agent-session lib passes locally.

### Links

- sympoies/nils-cli#4612
