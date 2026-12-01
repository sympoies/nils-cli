## 2026-12-01 - agent-session: a healthy turn settles a verified pending recovery (#4330)
<!-- devlog-id: 2026-12-01-agent-session-auth-observed-health-4330 -->

### Result

- A completed provider turn that began after the incident, on the same
  runtime, generation and account with no account switch pending, now settles
  an auth_failed incident as recovered even while a verified same-account
  recovery waits in deferred_until_idle. The recovery then ends as
  recovered_in_place and no stop or resume happens, so a resident that keeps a
  background tool open is no longer stranded in quarantine

### Why / context

- Observed health already settles incidents, but recover() skipped any
  incident whose recovery was verified and waiting for its restart, a rule
  meant for the turn in flight at the failure. A resident that kept completing
  turns never healed, and its restart waited on an idle guard that an open
  background tool keeps closed. The skip now applies only to turns that began
  before the incident or have no start time

### Evidence

- Red: cargo nextest run -p nils-agent-session --lib health_tests failed the
  positive case (status stayed auth_failed). Green: health_tests and
  auth_incident, 57 passed (including real hook events through
  observe_activity: a turn that began before the incident and completes after it leaves the
  restart scheduled, which goes red when the start bound is stubbed out; a
  later turn heals). Tests: a turn before the incident, an equal or
  unparseable start, an unbound or pending-switch account and a replaced
  runtime do not heal, and a failure after the heal quarantines again. The shared-refresh test now expects a busy sibling whose turn began
  after the incident to settle in place instead of restarting. The Linux-only recovery
  integration tests were not run on this macOS host

### Links

- <https://github.com/sympoies/nils-cli/issues/4330>
