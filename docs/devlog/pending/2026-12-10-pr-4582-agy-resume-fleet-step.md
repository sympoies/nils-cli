## 2026-12-10 - Delete pre-change agy session records before the resume upgrade
<!-- devlog-id: 2026-12-10-pr-4582-agy-resume-fleet-step -->

### Result

- Every agy session record created before agy resume, running or stopped, must
  be deleted before upgrading: its untagged process identity no longer parses,
  so stop proof fails as runtime-identity-unavailable and agent-session cannot
  stop, delete or resume that record until the host restarts. There is no
  compatibility read; start fresh sessions instead.
- Lib tests now prove the running resumed bridge holds the conversation writer
  lock, and that the configured model is applied again after session/load.

### Why / context

- The agy resume entry only named sessions still running; delete and stop
  teardown also run stop proof, so stopped records were left undeletable too
  (review of PR 4582).

### Evidence

- Replacing the bridge writer lock with no lock makes the resume load test fail
  with a lock that is still free; the agy lib tests pass with the lock in
  place.

### Links

- <https://github.com/sympoies/nils-cli/pull/4582>
- <https://github.com/sympoies/nils-cli/issues/4397>
