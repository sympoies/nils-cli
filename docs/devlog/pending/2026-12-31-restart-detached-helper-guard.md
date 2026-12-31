## 2026-12-31 - Protect detached helpers during in-place restart
<!-- devlog-id: 2026-12-31-restart-detached-helper-guard -->

### Result

- Linux restart checks the recorded spawn scope before sending input or
  committing a stop. Detached members are reported by PID and executable name,
  including for forced and account-driven restarts.

### Why / context

- A helper can detach after admission. Targeting only the verified tmux session
  avoids whole-cgroup signals and leaves no restart kill transaction to replay.

### Evidence

- Seven focused restart tests failed before the change and passed with the
  guard. The forced race fixture kept its late helper alive and returned a
  resume command.

### Links

- <https://github.com/sympoies/nils-cli/issues/4439>

### Follow-ups

- The shared survivor deadline, final failure receipts and post-release
  acceptance remain pending.
