## 2026-12-17 - agent-session: start --parent, service-start parent, and history resume keeps parent and role
<!-- devlog-id: 2026-12-17-issue-4836-lineage-start-resume -->

### Result

- start --parent <SESSION> [--parent-machine M --parent-created-at T] names the
  new session's parent: any session for an operator (opener null), only itself
  inside a managed session; a coordinator still needs a root.
- A service console start may name a parent; the relayed lineage carries it and
  the receipt identity includes it.
- Archiving records the session's opener, parent and role; a history resume
  restores them.

### Why / context

- Part 4 of #4836: resident restarts started as roots and were adopted
  afterwards, and a history resume dropped the parent and the role.

### Evidence

- start --parent, service-start parent and archive tests were red before the
  change and pass after.

### Links

- <https://github.com/sympoies/nils-cli/issues/4836>

### Follow-ups

- Part 5: resume-move keeps the parent and the role across hosts.
