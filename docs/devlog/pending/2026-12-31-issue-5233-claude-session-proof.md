## 2026-12-31 - Keep Claude archive ownership proof within one session
<!-- devlog-id: 2026-12-31-issue-5233-claude-session-proof -->

### Result

- Import and reconcile require a complete parent chain with the same stated
  session ID before a Claude answer can prove its input. A child inherits proof
  only within that session.

### Why / context

- Two registered owners could receive opposite halves of a turn. Ordinary
  prompts already showed the problem before literal interrupt prompts became
  eligible for recovery.

### Evidence

- Nine synthetic cases failed before the fix. All ten focused cases passed
  after the fix, including both interrupt markers, ordinary prompts, forward
  inheritance and byte-stable replay.

### Links

- <https://github.com/sympoies/nils-cli/pull/5621>
