## 2026-12-31 - Keep Claude archive ownership proof within one session
<!-- devlog-id: 2026-12-31-issue-5627-claude-session-ownership -->

### Result

- Import and reconcile require a complete parent chain with the same stated
  session ID before a Claude row claims an input or inherits proof. A row that
  states no sessionId carries no proof in either direction, and an answer that
  cannot reach its input proves none of the intervening rows.

### Why / context

- Two registered owners could receive opposite halves of one turn from a file:
  a self-proven answer claimed the input its parentUuid names across sessions,
  and forward inheritance never compared sessions. The fix was reviewed in
  #5621 and deferred here; the literal-marker cases stay with #5628.

### Evidence

- Six synthetic session-boundary cases in claude_copies failed on the pre-fix
  baseline f512c9201 and pass after the fix; the full nils-agent-memory suite
  passes; replay of an unchanged archive writes zero rows.

### Links

- <https://github.com/sympoies/nils-cli/issues/5627>
