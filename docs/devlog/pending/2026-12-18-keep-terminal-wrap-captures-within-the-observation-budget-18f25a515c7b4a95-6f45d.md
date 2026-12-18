## 2026-12-18 - Keep terminal wrap captures within the observation budget
<!-- devlog-id: 2026-12-18-keep-terminal-wrap-captures-within-the-observation-budget-18f25a515c7b4a95-6f45d -->

### Result

- The boundary and retained-paste fixtures handle ASCII pane reads, cursor
  motion and batched identity reads in the tmux shell wrapper. The CLI
  still checks the live composer and cursor before submission.

### Why / context

- Each Python startup consumed part of the guarded send budget. A slow capture
  also made retained status report unknown even after the fixture was idle.

### Evidence

- Delaying Python startup by 1.05 seconds for occupied captures failed both
  original assertions. Both passed with the same delay after the fixture
  change.

### Links

- <https://github.com/sympoies/nils-cli/issues/4852>
