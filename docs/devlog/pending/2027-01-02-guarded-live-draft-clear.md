## 2027-01-02 - Bind a live composer edit to the draft the caller saw
<!-- devlog-id: 2027-01-02-guarded-live-draft-clear -->

### Result

- The authenticated draft-clear/v1 route shares the prompt record lock and
  verifies a one-line edit before reporting an empty composer.

### Why / context

- A launch incarnation can stay the same while a person replaces the draft.
  Compare the exact draft fingerprint and preserve an unfinished claim even
  when only the cursor may have moved.

### Evidence

- Synthetic Claude and Codex HTTP fixtures exercise changed text, interrupted
  navigation, readback, receipt replay and both prompt lock orders.

### Links

- Refs #2691
