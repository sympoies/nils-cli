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

- Two new guarded-send tests failed on the base production sources and pass
  with the fix: a 3, 6, 9 and 15 row prompt with the real multi-line footer
  keeps every identity read in the proof batched, and a long or 40 wide
  character prompt is refused before pasting under injected per-call tmux
  latency (`pasted=false`, retryable, composer empty).
- `cargo nextest run -p nils-agent-session -E 'binary(guarded_send)'` passes;
  the full package run matches the base failure set. clippy with warnings as
  errors, `cargo fmt --check` and the strict file-size audit pass.
- Live drill with one disposable Claude session: normal tmux and all cores
  saturated submit 3, 6, 9 and 15 row prompts once; moderate injected latency
  still submits; heavy injected latency refuses before pasting and leaves no
  draft. The drill hosts' failure at three or more rows was not reproduced
  without injected latency.
