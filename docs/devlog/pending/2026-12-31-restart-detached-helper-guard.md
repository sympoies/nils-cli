## 2026-12-31 - Protect detached helpers during in-place restart
<!-- devlog-id: 2026-12-31-restart-detached-helper-guard -->

### Result

- Linux restart checks the recorded spawn scope before sending input or
  committing a stop. Detached members are reported by PID and executable name,
  including for forced and account-driven restarts.
- Restart allows up to ten seconds for a provider to finish after tmux
  hangs up. Verification returns on clearance. Ordinary teardown keeps
  its one-second limit.

### Why / context

- A helper can detach after admission. Targeting only the verified tmux session
  avoids whole-cgroup signals and leaves no restart kill transaction to replay.

### Evidence

- Seven focused restart tests failed before the change and passed with the
  guard. The forced race fixture kept its late helper alive and returned a
  resume command.
- A three-second attached exit left both a queued Claude switch and a
  forced restart stopped under the one-second limit. Both tests now
  relaunch once with the original conversation.

### Links

- <https://github.com/sympoies/nils-cli/issues/4439>

### Follow-ups

- The shared survivor deadline, final failure receipts and post-release
  acceptance remain pending.
