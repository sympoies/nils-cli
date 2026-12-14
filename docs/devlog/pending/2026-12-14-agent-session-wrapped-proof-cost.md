## 2026-12-14 - agent-session: bound the wrapped-paste proof cost for guarded sends
<!-- devlog-id: 2026-12-14-agent-session-wrapped-proof-cost -->

### Result

- A guarded Claude send batches the identity check inside its wrapped-paste
  proof into one tmux call per step.
- A Claude paste wider than 20 display cells is refused before pasting, with a
  retryable send-guard-observation-timeout, when one measured tmux round trip
  times 90 exceeds the remaining guard budget.
- Cleanup of a refused Claude paste sizes its own budget from a tmux round
  trip measured when cleanup starts: 2.5 s plus 48 round trips. A slowdown
  after admission can exhaust the send budget during the proof, but it no
  longer leaves the paste in the composer.

### Why / context

- On a saturated host the exact-text proof cost about 55 tmux invocations,
  exhausted the 15 s guard budget, and left the paste unsubmitted. The fixed
  2.5 s cleanup budget could not run the same proof before deleting, so the
  draft blocked every later send (#4694). The observation budget is unchanged.

### Evidence

- Pending live drill; filled in before handoff.
