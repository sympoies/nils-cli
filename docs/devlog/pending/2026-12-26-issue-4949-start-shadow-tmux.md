## 2026-12-26 - Start the fake tmux of the shadow reuse test before it measures it
<!-- devlog-id: 2026-12-26-issue-4949-start-shadow-tmux -->

### Result

- `codex_prompt_observation_is_reused_only_for_a_proven_quiet_window` starts its
  fake tmux script once before the first case. The 400 ms wait, the observer
  limit and the assertions are unchanged.

### Why / context

- The observer stops a tmux command after 250 ms and then runs the next one. On
  a macOS host the first start of a new script took about 215 ms. When that
  start was stopped early, the next start still waited for the rest of that
  time. When the total is longer than 400 ms, the test ends before the capture.

### Evidence

- The test failed twice in one local check. Alone it passed 40 of 40 times.
- With a temporary extra delay of 200 ms or 600 ms for every start until the
  first one is through, it fails at the same assertion. With the change it
  passes 5 of 5 times with 600 ms and with 1.1 s. That the start was slow in
  the failed check is an inference, not a trace.

### Links

- <https://github.com/sympoies/nils-cli/issues/4949>
