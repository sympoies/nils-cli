## 2026-12-17 - agent-session: resume-move keeps the parent, opener and role
<!-- devlog-id: 2026-12-17-issue-4836-lineage-resume-move -->

### Result

- The signed resume-move plan carries the source session's lineage {opener,
  parent, role}; the destination creates the moved session with them, on the
  CLI start and on a Console-relayed move.

### Why / context

- Part 5 of #4836: a moved session became a role-less root, and its children
  pointed at a stopped source record.

### Evidence

- The staged Codex move test was red before the change (prepare refused the
  plan member) and passes after.

### Links

- <https://github.com/sympoies/nils-cli/issues/4836>

### Follow-ups

- Both hosts of a move must run a version with this plan field, because the
  plan refuses unknown members.
