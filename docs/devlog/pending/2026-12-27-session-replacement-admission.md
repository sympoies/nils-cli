## 2026-12-27 - Allow a single session replacement at capacity
<!-- devlog-id: 2026-12-27-session-replacement-admission -->

### Result

- CLI, HTTP and both Console starts accept an exact `replaces` ID. One private
  claim records both occupants without changing session documents.

### Why / context

- Counting alone would grant a second exception after an unrelated exit.
  Rechecking both identities under the admission lock also frees a failed or
  cancelled reservation without a timer.
- During a handover, the other sessions alone can fill the limit. Check
  relaunch capacity before provider exit so a predictable refusal leaves
  the runtime running. Recheck on launch because occupancy can change.

### Evidence

- CLI and HTTP races, daemon restart, both exit orders, interrupted startup, ID
  reuse and Console replay passed with isolated fixtures.
- At three sessions with a limit of two, restart, queued account switch and
  authentication failover all failed after teardown before the fix. The same
  tests now verify refusal before teardown and a live original runtime.

### Links

- <https://github.com/sympoies/nils-cli/issues/5133>
