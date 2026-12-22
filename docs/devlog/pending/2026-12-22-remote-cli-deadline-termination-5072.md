## 2026-12-22 - Terminate the remote command after a remote-cli deadline
<!-- devlog-id: 2026-12-22-remote-cli-deadline-termination-5072 -->

### Result

- When the deadline of `remote-cli exec` or `shell` expires, a second bounded
  ssh request terminates the remote process group and reports
  `remote_termination` as `confirmed` or `unconfirmed`. The error text names
  `--timeout`.

### Why / context

- Stopping local OpenSSH left the remote command running, so a retry with a
  longer timeout doubled the load. The per-run marker already in the remote
  arguments identifies the group, so commands that finish in time send the same
  remote command as before.

### Evidence

- Regression tests run the fake remote side in its own session, including a
  command that ignores SIGTERM. A run over real OpenSSH to a Linux host left no
  process behind.

### Links

- <https://github.com/sympoies/nils-cli/issues/5072>
