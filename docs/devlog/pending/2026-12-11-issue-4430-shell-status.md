## 2026-12-11 - agent-session: recognize the Claude agents shell status
<!-- devlog-id: 2026-12-11-issue-4430-shell-status -->

### Result

- The agent-session shadow sampler now parses the 'shell' status of 'claude
  agents --json' explicitly and maps it to Busy: the session turn has ended
  while a background shell task still runs (observed on Claude Code 2.1.330).
  Unknown status values keep projecting as unavailable.

### Why / context

- Claude Code 2.1.330 added 'shell' to the session-registry status set; without
  explicit recognition, sessions in that state would project as
  claude_agents_unavailable even though the provider reports usable activity.

### Evidence

- A controlled disposable-session probe confirmed the meaning: registry status
  'shell' with a running background shell task, while the provider's own JSON
  listing reports the state as busy. A new parser test covers the 'shell'
  mapping; the existing unrecognized-status test keeps protecting the
  unknown-to-unavailable contract. Full local-fast validation passed (3930/3930
  tests).

### Links

- <https://github.com/sympoies/nils-cli/issues/4430>
