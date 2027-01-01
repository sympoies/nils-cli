## 2027-01-01 - Remove the retired history adapter and provider lease from agent-session
<!-- devlog-id: 2027-01-01-issue-3857-session-history -->

### Result

- Serve treats the removed launch profile history table as an unknown key. The
  catalog and heartbeat no longer invoke the DSH adapter or manage its writer
  lease.

### Why / context

- The retired launch profile already failed startup. The new diagnostic names
  the table, and the daemon leaves stored conversations and lease files alone.

### Evidence

- The serve configuration test with the literal dsh_history table first
  returned serve-config-invalid-value, then passed with
  serve-config-unknown-key and the full key path.

### Links

- <https://github.com/sympoies/nils-cli/issues/3857>
