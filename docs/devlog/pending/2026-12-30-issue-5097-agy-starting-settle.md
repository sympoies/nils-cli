## 2026-12-30 - Settle new agy startup from the observed idle bridge
<!-- devlog-id: 2026-12-30-issue-5097-agy-starting-settle -->

### Result

- A new agy session with a connected idle bridge and no turn now moves from
  starting to waiting: a worker thread observes the bridge's own idle readiness
  and reuses settle_starting with its exact runtime, generation, no-turn,
  no-pending-attention and healthy-runtime guards. No turn or completion is
  invented, a turn that starts at the same time wins, and starting never
  changes on age alone. A session that starts with a prompt spawns no observer,
  so its turn owns the phase from the first observation.

### Why / context

- Clients that wait for an idle phase before their first prompt never sent it:
  nothing reported readiness for a session whose first turn had not started
  yet, so it stayed starting although its bridge was connected and idle
  (#5097).

### Evidence

- Four startup_settle tests cover the idle-bridge settle without an invented
  turn, a closing bridge that never settles, the first prompt after readiness
  recording exactly one turn, and the authoritative provider_hook source. The
  two existing starting assertions (never-ran-a-turn retention,
  resumed-conversation load) migrated to the settled waiting phase in the same
  change.
- A quota test that sends right after an idle launch now waits for the
  recorded turn instead of the phase alone: the settled readiness can show
  waiting before the first turn is projected, which made the phase wait
  return the pre-turn state under parallel load.
- The Claude resume-switch fixture now removes the four ambient Claude
  endpoint keys it inherits: on a host that exports them the launch facts
  derive a custom endpoint and the account-conflict guard refuses the
  account switch the test means to exercise. Host state, not the test's
  subject; the fixture follows the established EnvGuard removal pattern.

### Links

- Refs #5097
