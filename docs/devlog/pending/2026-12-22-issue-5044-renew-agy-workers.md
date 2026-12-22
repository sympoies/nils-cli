## 2026-12-22 - Renew access-only agy workers between turns
<!-- devlog-id: 2026-12-22-issue-5044-renew-agy-workers -->

### Result

- Guarded sends and mailbox wakes reload the same conversation after external
  login renewal. An expired login blocks dispatch and an executor login failure
  alone cannot confirm work.

### Why / context

- agy 1.6.2 caches the login in the worker and can report expiration as
  assistant text followed by end_turn.

### Evidence

- Reproduced the false receipt on a disposable session. Verified a fresh worker
  on reload, a guarded command and a mailbox body read, plus 116 focused agy
  tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/5044>
