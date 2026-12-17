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
- Arrival collection is factored into collect_arrival and is_recipient_unread
  with no behavior change on the normal path; the final re-read does not re-run
  capability revalidation, which stays at wait start and on every loop
  iteration.

### Why / context

- On a loaded host the bounded budget raced a scheduled send, and the loop's
  last recv_timeout consumed the whole budget so the next lock_registry
  rejected a zero remainder before re-reading; an in-budget arrival was lost
  and the wait returned wait-timeout (#4357).

### Evidence

- Red-first: a delayed-arrival injection reproduced the wait-timeout failure on
  base at the success assertion and is green after the fix.
- Targeted suites green: mailbox_any_unread (12) and
  mailbox_wait_contention_tests (8); a mutation that ignores arrivals still
  fails with the natural wait-timeout signal.
- Stress 10/10 under one bounded background CPU worker with retries disabled;
  three runs under a private empty TMPDIR leave no temp-dir leftovers.

### Links

- Refs #4357
