## 2026-12-14 - agent-session: bound the wrapped-paste proof cost for guarded sends
<!-- devlog-id: 2026-12-14-agent-session-wrapped-proof-cost -->

### Result

- A guarded Claude send batches the identity check inside its wrapped-paste
  proof into one tmux call per step.
- A long Claude paste is refused before pasting, with a retryable
  send-guard-observation-timeout, when one measured tmux round trip times the
  proof's invocation count exceeds the remaining guard budget.

### Why / context

- On a saturated host the exact-text proof cost about 55 tmux invocations,
  exhausted the 15 s guard budget, and left the paste unsubmitted with no
  budget left to clean it up (#4694). The observation budget is unchanged.

### Evidence

- TODO
