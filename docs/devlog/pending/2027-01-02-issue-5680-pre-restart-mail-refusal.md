## 2027-01-02 - Explain mail handled before a session restart
<!-- devlog-id: 2027-01-02-issue-5680-pre-restart-mail-refusal -->

### Result

- agent-session message show refuses mail that an earlier incarnation of the
  same session already handled with the distinct code
  message-handled-before-restart instead of message-not-found, and the refusal
  discloses no body, sender or category.

### Why / context

- Same-session resume continuity carries only unread mail, so read and
  acknowledged mail stays with the incarnation that handled it and can never be
  presented again. Recipients could not tell that refusal from a wrong or
  deleted message ID. The new refusal reuses the carry's own persisted_before
  boundary, so mail of another session ID and mail persisted before a recreated
  session record still return message-not-found, and no stored field or
  registry format changed.

### Evidence

- cargo test -p nils-agent-session --test integration resume_ passes 107 tests
  with 0 failures; the new test was first recorded red on origin/main 447753f2
  with message-not-found where message-handled-before-restart was expected.

### Links

- <https://github.com/sympoies/nils-cli/issues/5680>
