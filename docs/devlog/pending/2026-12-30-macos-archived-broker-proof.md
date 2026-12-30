## 2026-12-30 - Verify the stopped macOS broker before restoring an archived ID
<!-- devlog-id: 2026-12-30-macos-archived-broker-proof -->

### Result

- History can restore a managed ID after archive deletion when the revoked
  broker proves its process group is gone.

### Why / context

- The archived session record is gone and the new pane can already own the tmux
  name. The broker retains the prior launch identity.

### Evidence

- Two agy History fixtures reproduced the refusal on macOS and passed after the
  fix. A broker test rejects reuse while the prior group is live.

### Links

- Refs #5520
