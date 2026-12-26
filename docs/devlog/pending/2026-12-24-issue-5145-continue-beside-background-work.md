## 2026-12-24 - Continue a failed Claude turn beside background work
<!-- devlog-id: 2026-12-24-issue-5145-continue-beside-background-work -->

### Result

- A Claude turn that failed on authentication gets one continuation in the
  running process when a verified newer publication exists and only background
  work keeps the session busy. The background task survives, and the receipt
  shows the reason background_work.

### Why / context

- The guarded restart waits for idle and would end the background task, so such
  a session stayed quarantined for hours. A capability_missing refusal is now
  watched for a later publication too, because it ended recovery without a
  wait.

### Evidence

- The five new continuation tests failed before the change and pass after it,
  with the other tests of the changed modules.

### Links

- <https://github.com/sympoies/nils-cli/issues/5145>
