## 2026-12-31 - Bind Claude authentication detection to the current runtime
<!-- devlog-id: 2026-12-31-issue-4891-runtime-auth-health -->

### Result

- List and board rows use current native evidence across terminal samples and
  expose fixed guidance for degraded detection.

### Why / context

- A successful capture obscured working hooks. A carried failed turn could also
  make a new runtime look confirmed before its first hook.

### Evidence

- Four regression cases failed before the change. The focused run passed all
  165 tests, including a synthetic HTTP StopFailure and an inferred terminal
  match.
- Two additional regression cases reproduced false confirmation after replay
  corruption and after a later turn replaced a carried failure. Detection now
  checks the accepted failure in the current snapshot or retained journal.

### Links

- <https://github.com/sympoies/nils-cli/issues/4891>

### Follow-ups

- Poll live Claude rows after release and restart runtimes missing managed
  hooks.
