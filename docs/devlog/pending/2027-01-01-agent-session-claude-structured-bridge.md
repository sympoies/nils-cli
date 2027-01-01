## 2027-01-01 - Add the internal Claude stream-json bridge
<!-- devlog-id: 2027-01-01-agent-session-claude-structured-bridge -->

### Result

- The bridge checks the CLI and subscription, owns the conversation lock and
  tracks text turns and interrupts. Claude structured mode remains unavailable
  for creation.

### Why / context

- The shared runtime needs a second provider without changing existing terminal
  or agy sessions.

### Evidence

- The stream-json fixture exercises the shared contract and billing,
  environment, permission and teardown boundaries.

### Links

- <https://github.com/sympoies/nils-cli/issues/5208>
