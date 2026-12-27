## 2026-12-27 - Rebind keeps the continuity chain after a timed-out clear
<!-- devlog-id: 2026-12-27-issue-5348-rebind-clear-link -->

### Result

- `agent-session rebind` records one `clear` continuity link when a clear
  receipt proves that this runtime submitted a managed clear of the bound
  conversation and did not confirm it. Without that proof it records no link,
  as before.

### Why / context

- A clear can time out after the provider switched. The new identity was then
  only in the observation file, and the recovery that the timeout message names
  changed the binding without a link. The next lifecycle operation started a
  new chain, so a relay with an older grant could no longer connect it. A
  receipt counts only if the clear was submitted after the current binding was
  made, because a session can return to a conversation that an earlier clear
  left.

### Evidence

- The regression test failed before the fix with an empty chain and passes
  after it. Tests also cover a second managed clear, a late clear hook, and
  receipts that prove nothing.

### Links

- <https://github.com/sympoies/nils-cli/issues/5348>
