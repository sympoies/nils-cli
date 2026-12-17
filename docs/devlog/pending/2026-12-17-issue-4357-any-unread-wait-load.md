## 2026-12-17 - Any-unread wait re-reads the registry once at the deadline
<!-- devlog-id: 2026-12-17-issue-4357-any-unread-wait-load -->

### Result

- The event-driven any-unread wait now makes one final non-blocking registry
  re-read when its budget is exhausted, so an arrival published within the
  budget is returned even when the notification stream stayed silent until
  then.
- WaitBudget::lock_registry_final performs that read under a single
  zero-timeout Observational acquisition: it persists nothing past the
  deadline, and a contended registry lock keeps the plain wait-timeout error.
- Arrival collection is factored into collect_arrival and is_recipient_unread.
  The deadline read re-runs capability revalidation exactly like every loop
  iteration before returning rows: a session revoked while the wait was in
  flight is refused instead of draining its retained unread mail, and a
  bounded wait whose authority holds still owes the plain wait-timeout.
- A message is an arrival of a wait only when it was published at or before
  the wait's wall-clock deadline, on the loop path and on the deadline read
  alike: a waiter descheduled across expiry cannot deliver mail published
  after its budget.
- Each admitted message carries a publication stamp the commit operation
  samples as it begins, under the exclusive lock and after every admission
  step, before the registry is serialized: writers admit through
  `LockedRegistry::admit_message`, and the save stamps the admitted rows, so
  the deadline gate binds stamped rows to committed publication instead of
  to a sample a sender takes before admission. Unstamped rows keep the
  created-time bound, so a sender descheduled across expiry publishes a row
  the deadline read excludes.

### Why / context

- On a loaded host the bounded budget raced a scheduled send, and the loop's
  last recv_timeout consumed the whole budget so the next lock_registry
  rejected a zero remainder before re-reading; an in-budget arrival was lost
  and the wait returned wait-timeout (#4357).
- Review of the delivery (PR #4863) found the deadline read carried weaker
  authority than a loop iteration and that arrival collection ignored
  publication time; both were tightened with red-first regression tests.
- Review of the first repair found the cutoff still gated on the created-time
  sample, which the sender takes before admission and saves much later: a
  sender paused between sampling and save published after the waiter's
  deadline while its creation stamp stayed within budget, and the deadline
  read delivered it. Eligibility is now bound to registry publication.
- Review of the second repair found the publication stamp still sampled
  before the registry commit: the writers stamped before quota accounting,
  receipt storage, and the save itself, so a sender descheduled after its
  sample committed after expiry carrying a within-budget stamp. Stamping now
  happens on the commit path, after every admission step and under the lock,
  centrally for all three admission writers.

### Evidence

- Red-first: a delayed-arrival injection reproduced the wait-timeout failure on
  base at the success assertion and is green after the fix.
- Review-round regressions, red without the fix and green with it: the
  deadline-read revalidation is gated in-process at the deadline read's only
  zero-timeout acquisition, where a production broker revocation is refused
  instead of delivering the retained mail; the deadline-bound tests deliver
  post-deadline mail without the bound and refuse it with the bound.
- Late-publication regression, red without the commit-path stamp and green
  with it: a cfg(test) gate pauses a real send after receipt storage and
  before the commit; the deadline read delivers the late row without the
  stamp and refuses it with wait-timeout for that row alone with it. With
  the earlier writer-level sample and the gate held at the commit position
  the deadline read still delivered the row, which is the red record for
  this round. The control wait runs with the waiter already parked before
  its first read and the notification delayed through expiry, and still
  returns the row published within budget.
- Targeted suites green: mailbox_any_unread (14) and
  mailbox_wait_contention_tests (11); a mutation that ignores arrivals still
  fails with the natural wait-timeout signal.
- Stress 10/10 under one bounded background CPU worker with retries disabled;
  three runs under a private empty TMPDIR leave no temp-dir leftovers.

### Links

- Refs #4357
