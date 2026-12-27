## 2026-12-27 - Admit a different Claude account during authentication quarantine
<!-- devlog-id: 2026-12-27-claude-quarantine-switch-admission -->

### Result

- A running Claude session can switch accounts before its turn reaches waiting
  when the input guard confirms authentication quarantine. The receipt records
  auth_quarantine.

### Why / context

- A failed turn can stay busy while the runtime refuses input. Check the
  quarantine again after credential preflight so the exception ends when
  recovery succeeds.

### Evidence

- The synthetic regression on the original code retained the old incarnation
  and queued the switch with turn_busy. It also checks refusal of stale
  incarnations and unknown accounts.

### Links

- Refs #4671
