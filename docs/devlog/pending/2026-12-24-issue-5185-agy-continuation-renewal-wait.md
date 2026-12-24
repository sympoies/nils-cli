## 2026-12-24 - agy continuation waits for the login renewed after expiry
<!-- devlog-id: 2026-12-24-issue-5185-agy-continuation-renewal-wait -->

### Result

- An eligible expiry now records its failed turn at once and waits up to
  360 s (the 300 s renewal window plus a 60 s pull budget, polled every
  250 ms) for a newer usable login, then reloads once and sends exactly one
  continuation prompt. The record is durable before the wait, so a provider
  exit or a session stop during the wait cannot take the failure back.
- The failure record now says why continuation did not happen:
  last_turn.continuation_refused is no_newer_login when the wait ends empty
  (annotated on the retained turn), and unconfirmed_command when a command
  lacks a correlated process exit (recorded with the failure).
- During the wait input stays busy, a queued mailbox wake stays queued, an
  interrupt ends the wait at once without continuing, and session stop and
  delete are not delayed.

### Why / context

- An agy login expiry near the renewal boundary failed the turn even though the
  authority renewed seconds later: resume checked for a strictly newer login
  exactly once, at the failure moment.
- agy renews only inside the last ~300 s before expiry, and observed renewals
  reached the replica 34-52 s after the failure (sympoies/nils-cli#5185).

### Evidence

- Test-first: a_login_renewed_after_the_failure_continues_once failed on
  unmodified code with one prompt instead of two, and passes after the fix.
  The wait-interruption regressions from review (a provider exit and a
  session stop during the wait) failed on head f6c995c1c with the held
  record lost, and pass after the repair; the continuation module runs
  17/17.
- Crate validation: the nils-agent-session nextest suite, clippy --all-targets
  --all-features -D warnings, cargo fmt --check, and the file-size audit.

### Links

- sympoies/nils-cli#5185

### Follow-ups

- Post-release live acceptance (nils-cli#5185): rerun the live expiry scenario
  after release; the turn must continue without any user message and no step
  may run twice.
