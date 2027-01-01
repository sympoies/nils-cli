## 2027-01-01 - Give each remote auth export its own SSH connection
<!-- devlog-id: 2027-01-01-auth-remote-ssh-connection -->

### Result

- All three provider CLIs pass `-o ControlPath=none` on every export, including
  a plain fallback after a failed refresh.

### Why / context

- An SSH master owned by another process can disappear during a pull. A fresh
  handshake removes that dependency while preserving SSH host settings.

### Evidence

- The fake SSH client reported six missing options before the fix. All six
  shared transport tests passed afterward, including the three selectors and
  their fallbacks.

### Links

- Refs #5509
