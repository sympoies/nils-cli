## 2026-12-09 - Settle unannounced Claude turns from their own Stop and idle
<!-- devlog-id: 2026-12-09-issue-4444-successor-stop-idle -->

### Result

- A Stop of an unannounced successor turn followed by structured idle now
  closes the stale open turn, so the session settles to waiting and guarded
  wakes are admitted.

### Why / context

- A wake-started turn arriving before the previous Stop was settled could only
  complete through an idle notification; its own Stop was never a completion
  candidate.

### Evidence

- The replay for a successor Stop plus idle reproduced the unsettled turn
  before the fix; open tools, later work and known older turn ids stay blocked.

### Links

- <https://github.com/sympoies/nils-cli/issues/4444>
