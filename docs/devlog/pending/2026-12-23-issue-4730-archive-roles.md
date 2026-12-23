## 2026-12-23 - Archive only sessions whose role is on a list
<!-- devlog-id: 2026-12-23-issue-4730-archive-roles -->

### Result

- The conversation archive stores only sessions whose role is on the `roles`
  list of `archive.toml`. The list is empty by default, so nothing is archived
  until an operator sets it.

### Why / context

- The archive holds private text. Each host now chooses which sessions it keeps,
  and a release without that choice stores nothing.

### Evidence

- The tests run the real hook command with a listed role, another role, no role,
  an empty list and a missing list. The last four leave no row in the archive or
  the spool.

### Links

- <https://github.com/sympoies/nils-cli/issues/4730>
