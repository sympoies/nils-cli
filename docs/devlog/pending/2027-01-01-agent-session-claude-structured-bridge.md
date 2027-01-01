## 2027-01-01 - Add the internal Claude stream-json bridge
<!-- devlog-id: 2027-01-01-agent-session-claude-structured-bridge -->

### Result

- The bridge checks the CLI and subscription, owns the conversation lock and
  tracks text turns and interrupts. Claude structured mode remains unavailable
  for creation.
- A queued prompt needs its own command start or tagged work for confirmation.
  An interrupt keeps the turn busy until both its receipt and the result arrive.

### Why / context

- The shared runtime needs a second provider without changing existing terminal
  or agy sessions. Background work can precede a queued prompt, and the
  interrupt receipt can arrive after the result. Admitting a prompt in that
  gap would expose it to the previous interrupt's deadline.

### Evidence

- The stream-json fixture exercises the shared contract and billing,
  environment, permission and teardown boundaries.
- Regression tests reproduced a false confirmation and a second write before
  the receipt. They now verify that an uncertain claim stays consumed, both
  event orders block new writes and a missing receipt closes admission.

### Links

- <https://github.com/sympoies/nils-cli/issues/5208>
