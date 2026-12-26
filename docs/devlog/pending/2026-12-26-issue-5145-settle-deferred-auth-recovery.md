## 2026-12-26 - Settle Claude auth recovery that was deferred or impossible
<!-- devlog-id: 2026-12-26-issue-5145-settle-deferred-auth-recovery -->

### Result

- A tool call left open by a turn that failed on authentication no longer holds
  recovery forever. When the provider reports an idle session, the session gets
  its one continuation, or the guarded restart if no message is left.
- A quarantined session gets the result recovery_deadline once its recovery
  deadline passed, and an account switch to the same account then recovers it
  or names what blocks it.
- A missing broker capability waits up to 120 seconds and then has its own
  result, blocked_capability_missing. An external recheck may act during that
  wait.
- A session that works again settles its incident, and alerts nobody received
  are withdrawn. Only a turn that began with its own prompt counts: a late hook
  of the failed turn or a subagent's tool call settles nothing.

### Why / context

- Such sessions stayed quarantined without a result, or kept an alert open
  after they worked again. A broker that was still starting looked like a
  missing credential.

### Evidence

- The eight new tests for these cases failed on the old code and pass after the
  change, with the other tests of the changed modules. So did the tests for late
  hooks, which a security review of the first version asked for.

### Links

- <https://github.com/sympoies/nils-cli/issues/5145>
