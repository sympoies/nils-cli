## 2026-12-01 - agent-session: fence the registry while a wake deferral is active (#4324)
<!-- devlog-id: 2026-12-01-agent-session-fence-wake-deferral-4324 -->

### Result

- The coordination registry is stored as v8 while a wake deferral is active, so
  a binary that predates deferrals refuses the store instead of rewriting it
  and silently dropping the deferral; once none remains the fence returns to
  the version it held before (a sticky v3 to v7 rung stays, kept in
  deferral_floor)

### Why / context

- wake_deferrals shares the registry file but the schema fence was not raised,
  and Registry does not preserve unknown fields, so an older binary saving the
  registry released the wakes a clear was deferring

### Evidence

- Red: cargo nextest run -p nils-agent-session --lib an_active_deferral_raises
  the_fence_drops_back failed (stored version v1 instead of v8 while a deferral
  was active). Green: wake_deferral, coordination, projection and clear tests,
  381 passed; own-compat-audit passes with one new current-contract row for the
  v7/v8 reader line. Not done: a warning from clear --wait-idle when the target
  runs an older binary, because the consumer is the serve daemon, whose release
  the registry does not record

### Links

- <https://github.com/sympoies/nils-cli/issues/4324>
