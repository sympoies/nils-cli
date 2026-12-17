## 2026-12-17 - agent-session: lineage set-parent replaces lineage adopt
<!-- devlog-id: 2026-12-17-issue-4836-lineage-set-parent -->

### Result

- lineage set-parent <CHILD> (--parent <SESSION> [--parent-machine M
  --parent-created-at T] | --clear) --if-revision N is the one command that
  moves a parent; lineage adopt is removed.
- Only an operator or the child's current parent may call it; a coordinator
  never gets a parent; cycles and chains deeper than 64 (including the child's
  local descendants) are refused.

### Why / context

- Part 3 of #4836: adoption had no permission check, so any session could adopt
  any other on the same host, including a coordinator.

### Evidence

- New set_parent integration tests and the rewritten board_relay managed test
  were red on the part 2 code and pass after.

### Links

- <https://github.com/sympoies/nils-cli/issues/4836>
