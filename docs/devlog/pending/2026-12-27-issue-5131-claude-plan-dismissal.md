## 2026-12-27 - Dismiss a live Claude plan with one Escape
<!-- devlog-id: 2026-12-27-issue-5131-claude-plan-dismissal -->

### Result

- Guarded sends can dismiss a recognized plan. Permission inventory directs
  operators to attach for approval or send Escape to dismiss.

### Why / context

- Claude Code 2.1.354 offers permission-mode changes on the plan screen.
  Treating it as an ordinary permission dialog would allow Enter to choose a
  mode. The reviewed hook range stays at 2.1.317.

### Evidence

- Captured a synthetic 110×36 plan in private tmux. One Escape restored the
  composer in the same Claude process. The guarded-send regression failed
  before the change and all 28 permission cases passed afterward.

### Links

- <https://github.com/sympoies/nils-cli/issues/5131>
