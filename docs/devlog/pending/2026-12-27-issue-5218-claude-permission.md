## 2026-12-27 - Separate Claude permission display from input admission
<!-- devlog-id: 2026-12-27-issue-5218-claude-permission -->

### Result

- A fresh busy listing can show work during one exact approval while the
  controller keeps guarding input. Later main-thread tool activity retires a
  denied call only with a matching primary error result.

### Why / context

- Claude Code 2.1.354 emitted no approval hook during a 65-second command.
  Denial with feedback continued without Interrupt or a result hook. The
  transcript result could arrive after the next tool started.

### Evidence

- An isolated loopback probe confirmed the order. Both activity regressions
  failed on the baseline and passed after the change.

### Links

- <https://github.com/sympoies/nils-cli/issues/5218>
