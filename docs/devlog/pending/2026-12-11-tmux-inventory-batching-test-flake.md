## 2026-12-11 - Make tmux inventory batching test independent of host load
<!-- devlog-id: 2026-12-11-tmux-inventory-batching-test-flake -->

### Result

- The batching test now runs the bounded snapshot with a wide timeout instead
  of the 250 ms production budget; the production budget is unchanged.
- Fixture rows put the maximum in the middle so first-row-wins, last-row-wins
  and minimum selection each fail the test.

### Why / context

- Under host load the fake tmux script took longer than 250 ms to start, the
  snapshot timed out and returned None, so the test unwrap panicked.

### Evidence

- Stress loop of 32 concurrent runs per round with CPU burners: 64/64 failed
  before, 640/640 passed after (20 rounds).

### Links

- sympoies/nils-cli#4448
