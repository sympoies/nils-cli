## 2026-12-27 - Dismiss a live Claude plan with one Escape
<!-- devlog-id: 2026-12-27-issue-5131-claude-plan-dismissal -->

### Result

- Guarded sends can dismiss a recognized plan. Permission inventory directs
  operators to attach for approval or send Escape to dismiss.

### Why / context

- Claude Code 2.1.354 offers permission-mode changes on the plan screen.
  Treating it as an ordinary permission dialog would allow Enter to choose a
  mode. The reviewed hook range stays at 2.1.317.
- Starting in plan mode and entering it from bypass permissions produce
  different first choices. At 80 columns the latter wraps and the footer
  shortens the path. The matcher checks the observed controls in both cases.

### Evidence

- Captured a synthetic 110×36 plan in private tmux. One Escape restored the
  composer in the same Claude process. Captured the other first choice at
  110×36 and 80×36. Each layout reproduced the refusal before its fix.

### Links

- <https://github.com/sympoies/nils-cli/issues/5131>
