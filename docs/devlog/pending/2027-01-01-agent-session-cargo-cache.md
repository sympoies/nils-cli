## 2027-01-01 - Keep plain Cargo cache servers outside managed Linux sessions
<!-- devlog-id: 2027-01-01-agent-session-cargo-cache -->

### Result

- The launcher prepares a clean shared socket before the pane starts. Delete
  requires the server marker before retaining an orphaned cache process.

### Why / context

- A cold socket alone let Cargo start a marked server. Stopping the server on
  delete could disconnect active clients.

### Evidence

- An isolated plain Cargo build reproduced the failed close. Starting the
  server in a separate user service let ordinary delete succeed with a client
  still connected.

### Links

- <https://github.com/sympoies/nils-cli/issues/5273>
