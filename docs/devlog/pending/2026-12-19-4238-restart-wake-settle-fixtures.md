## 2026-12-19 - restart+wake settle regression fixtures; symptom not reproducible on main or v1.46.0 (#4238)
<!-- devlog-id: 2026-12-19-4238-restart-wake-settle-fixtures -->

### Result

- Two regression fixtures added to the agent-session restart test suite: one
  settles the chain on hand-written generation-fenced idle evidence, the other
  drives the real sampling path (bounded claude agents --json fetch, fenced
  store, settle-on-read); both assert the wake turn settles to waiting and the
  delete --if-idle gate primitives accept the settled state
- The reported symptom (phase stuck working after an in-place restart and one
  processed wake) does not reproduce on current main nor on the v1.46.0 tag:
  both fixtures pass at both revisions with no production change
- Tier A evidence record closed with a non-testable waiver and a declared
  residual gap; the issue is labeled state::needs-info pending a live recheck
  on the current release

### Why / context

- Live acceptance on v1.46.0 observed phase=working for over three minutes
  after a restart plus a processed wake, with later restart and delete
  --if-idle refusing the session; the issue was not root-caused
- The fixtures establish that the production-equivalent chain settles at both
  revisions, so the live factor is beyond fixture reach (Stop payload
  qualifiers, hook delivery through the real pane environment, provider listing
  for a resumed incarnation); a defensive fix without a repro is not justified

### Evidence

- cargo nextest run -p nils-agent-session --lib a_restart_wake_turn_settles: 2
  passed on main and the same two pass in a v1.46.0 tag worktree
- Full nils-agent-session lib suite 3079/3087; the 8 load-induced flakes in
  untouched modules each pass on individual rerun; main-branch CI green

### Links

- <https://github.com/sympoies/nils-cli/issues/4238>

### Follow-ups

- Live recheck of #4238 on the current release, routed by the dispatcher to the
  tester queue under #4645
