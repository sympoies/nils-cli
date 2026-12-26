## 2026-12-26 - agent-session: follow one Claude relaunch during a queued clear (#4809)
<!-- devlog-id: 2026-12-26-queued-claude-clear-relaunch-4809 -->

### Result

- A queued clear repeats admission on the replacement launch within its
  original idle deadline. The receipt, confirmation and initial prompt use that
  launch.

### Why / context

- A config directory change can relaunch Claude while clear waits. Pinning the
  initial launch refused a valid reset, while following a relaunch after
  submission could replay input.

### Evidence

- The synthetic config switch returned session-runtime-changed before the fix.
  The regression now verifies one clear and one card in the fresh conversation,
  with no replay after a later relaunch.

### Links

- <https://github.com/sympoies/nils-cli/issues/4809>
