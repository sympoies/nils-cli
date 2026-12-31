## 2026-12-29 - Exercise installed Claude account switching in an offline guest
<!-- devlog-id: 2026-12-29-claude-auth-guest -->

### Result

- Added a disposable two-account broker and loopback API with guarded switching
  and authentication recovery checks.

### Why / context

- A nested cgroup2 bind prevented verification after the pane scope vanished. A
  single guest mount preserved the identity needed by the existing teardown
  guard.

### Evidence

- The installed idle switch retained its conversation, advanced generation once
  and answered a fresh prompt. A busy switch queued until its held response
  finished. The installed hook quarantined the failed turn and an actual
  draft survived Re-verify. The empty-composer release check failed on a
  native hint and left the follow-up checks unrun.

### Links

- Refs #2954
- Refs #5505
