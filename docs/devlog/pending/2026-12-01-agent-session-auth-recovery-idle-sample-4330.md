## 2026-12-01 - agent-session: auth recovery samples idle itself, recheck lease (#4330)
<!-- devlog-id: 2026-12-01-agent-session-auth-recovery-idle-sample-4330 -->

### Result

- The verified Claude auth recovery's idle guard takes the same bounded live
  sample a waiting clear takes when the last turn has no post-Stop idle proof,
  so a resident with no serve poller no longer defers forever on
  completion-evidence-pending. Busy, waiting and unavailable samples keep
  deferring
- A recovery deferred on the idle guard for more than 30 minutes no longer
  refuses a same-account recheck with recovery_in_progress; every other active
  state keeps blocking. The sample is taken only by the recovery
  (acquire_sampled), so delete --if-idle still names a missing idle proof

### Why / context

- Serve stores post-Stop samples only while a client polls its session list,
  so an idle session with no poller kept its quarantine and every wake was
  refused as auth-quarantined; the same class #4304 fixed for clear

### Evidence

- Red: the recovery guard test failed with completion-evidence-pending before
  the sample was taken (provider idle must admit, busy must stay deferred); the
  lease tests did not compile before the lease function existed. Green:
  cargo nextest run -p nils-agent-session --lib auth_recovery_guard
  a_recent_active a_recovery_older a_settled_recovery. The Linux-only recheck
  integration tests were not run on this macOS host

### Links

- <https://github.com/sympoies/nils-cli/issues/4330>
