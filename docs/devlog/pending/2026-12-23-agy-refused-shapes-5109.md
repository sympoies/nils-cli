## 2026-12-23 - Approve agy multi-edit calls and long-running commands
<!-- devlog-id: 2026-12-23-agy-refused-shapes-5109 -->

### Result

- The agy bridge approves an edit_file call with several edits and a command
  with NotificationTimeoutSeconds. The audit names a refused command field, and
  list and glance show the last denial.

### Why / context

- agy ends its turn on a refusal and reports that the user denied it, so a
  dispatched author stopped on safe work. The shapes come from disposable agy
  1.6.2 sessions. The other optional field that agy lists for commands,
  IsDaemon, was not observed and stays refused.

### Evidence

- Six regression tests failed before the change and pass after it.

### Links

- <https://github.com/sympoies/nils-cli/issues/5109>
