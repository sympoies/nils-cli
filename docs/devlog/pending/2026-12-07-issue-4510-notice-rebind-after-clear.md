## 2026-12-07 - agent-session native notice rebinds after a confirmed clear
<!-- devlog-id: 2026-12-07-issue-4510-notice-rebind-after-clear -->

### Result

- The Claude notice module rebinds on every interactive session.start, so a
  confirmed clear (SessionEnd then SessionStart under a new provider session
  id) rebinds ready.json to the new provider session and the next mailbox wake
  delivers natively instead of falling back to a plain-text prompt
- The session.end handler and the failed-start path clear the timer handle so
  a later start rebinds without cancelling an already stopped timer, and a
  start without a preceding end cancels the previous timer first

### Why / context

- register.js bound the provider session id once behind a started guard; a
  confirmed clear rotates the provider session id, so every later offer failed
  the binding check and the daemon kept reporting the notice runtime
  unavailable (#4510)

### Evidence

- Tier A: the new clear-lifecycle test fails red before the fix (ready.json
  carries no binding for the new provider session id: the clear's session.end
  rewrote it to unavailable and the started guard prevented any rebind) and
  passes after
- guarded_send suite 223 passed; notice lib tests 28 passed; module contract
  tests 3 passed against the installed Claude Code; cargo fmt clean
- the local-fast entrypoint passes every stage except the nextest stage: the
  full crate suite (3816 tests) fails only 104 tmux-dependent restart/serve
  tests, and a full-suite run on the unmodified base fails the identical 104
  (a host tmux environment issue, unrelated to this change); the branch run
  excluding those 104 passes, including the new clear test

### Links

- <https://github.com/sympoies/nils-cli/issues/4510>
