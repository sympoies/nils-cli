## 2026-12-14 - agent-session: bound the wrapped-paste proof cost for guarded sends
<!-- devlog-id: 2026-12-14-agent-session-wrapped-proof-cost -->

### Result

- A guarded Claude send batches the identity check inside its wrapped-paste
  proof into one tmux call per step.
- A Claude paste wider than 20 display cells is refused before pasting, with a
  retryable send-guard-observation-timeout, when one measured tmux round trip
  times 90 exceeds the remaining guard budget.
- Cleanup of a refused Claude paste sizes its own budget from a tmux round
  trip measured when cleanup starts: 2.5 s plus 48 round trips for a wrapped
  paste, and at least the 15 s hold budget or 64 round trips for a collapsed
  `[Pasted text #N]` placeholder. The placeholder cursor proof always gets its
  three identity-fenced reads instead of a fixed 2 s window. A slowdown after
  admission can spend the send budget during the proof, but it no longer
  leaves the paste in the composer.

### Why / context

- On a saturated host the exact-text proof cost about 55 tmux invocations,
  exhausted the 15 s guard budget, and left the paste unsubmitted. Cleanup ran
  the same kind of proof on a fixed wall-clock budget, so the draft blocked
  every later send (#4694). The 15 s observation budget is unchanged.

### Evidence

- Red before green, with injected per-call latency in the fixture tmux: a long
  and a 40 wide character prompt were pasted and left at 200 to 500 ms per
  call; a 9-row prompt admitted at 40 ms and slowed to 600 ms after the paste
  was left with `cleared=false`; a collapsed 801-character paste slowed to
  500 ms after the paste kept its placeholder. All four pass with the fix, and
  a 3 to 15 row prompt with the real footer keeps every proof identity read
  batched.
- `cargo nextest run -p nils-agent-session -E 'binary(guarded_send)'` passes
  (255 tests; single load flakes on the shared build host passed when rerun
  alone). clippy with warnings as errors, `cargo fmt --check` and the strict
  file-size audit pass.
- Live drill on one disposable Claude session in an 80x24 pane, with a tmux
  latency shim and every core busy under stress-ng. At 0.4 s and 0.45 s per
  call, the 2-row wide-character, 3, 6, 9 and 15 row and 420-character prompts
  were all refused before pasting, retryable, with an empty composer. Admitted
  at 0.04 s and slowed to 0.5 s after the paste, all six ended with an empty
  composer: two were withheld and cleared, the collapsed 15-row paste was
  cleared, and three were delivered once but reported unconfirmed with the
  delivery claim retained. The session was deleted afterwards.
