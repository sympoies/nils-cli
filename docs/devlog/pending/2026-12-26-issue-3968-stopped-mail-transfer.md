## 2026-12-26 - Unread mail can move from a stopped session to its successor
<!-- devlog-id: 2026-12-26-issue-3968-stopped-mail-transfer -->

### Result

- Added the operator command `message transfer`: it previews by default, and
  `--apply` moves the unread mail of a proven stopped session to a named
  successor on the same machine
- A source message becomes `transferred` in the same registry save that
  persists its copy, so a rerun creates no second copy and a guarded delete
  sees it as handled

### Why / context

- `message forward` refuses a stopped source, so unread mail blocked `delete
  --if-unread-empty` with no supported way to hand it over
- A transfer to another machine is refused: the federation relay does not admit
  a stopped sender, and that part needs a separate relay contract

### Evidence

- Tests for refused sources and destinations and for the guarded-delete race
  failed before the change and pass with it

### Links

- <https://github.com/sympoies/nils-cli/issues/3968>
