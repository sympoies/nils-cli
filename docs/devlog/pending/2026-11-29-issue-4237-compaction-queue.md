## 2026-11-29 - agent-session: queue Claude prompts submitted during compaction
<!-- devlog-id: 2026-11-29-issue-4237-compaction-queue -->

### Result

- A Claude structured prompt submitted while the pane shows compaction now
  waits unlocked for up to 60s and is pasted once after compaction ends; past
  the bound the keyed receipt is refused with claude-compaction-in-progress.

### Why / context

- Claude drops input typed during compaction, so the old route pasted it and
  returned an unknown receipt with the input lost. The provider native state
  does not report compaction, so the visible pane status line is the signal.

### Evidence

- Fixture red on origin/main (unknown receipt), green after; focused
  agent-session tests and nils-cli-checks-entrypoint --local-fast pass.

### Links

- <https://github.com/sympoies/nils-cli/issues/4237>
