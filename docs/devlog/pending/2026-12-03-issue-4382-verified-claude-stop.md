## 2026-12-03 - Settle verified Claude Stops with detached tasks
<!-- devlog-id: 2026-12-03-issue-4382-verified-claude-stop -->

### Result

- Settle the exact accepted Claude Stop when the bound provider reports idle,
  even if detached tasks remain and idle_prompt never arrives.

### Why / context

- A nonempty background task list excluded the native idle completion path. The
  Stop stayed open without a completion notification.

### Evidence

- The fake-provider dispatcher regression failed with Working on the baseline
  and passed with Waiting and one wake after the fix. The busy-provider and
  normal idle_prompt cases passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/4382>
