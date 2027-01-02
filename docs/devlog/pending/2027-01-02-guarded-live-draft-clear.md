## 2027-01-02 - Bind a live composer edit to the draft the caller saw
<!-- devlog-id: 2027-01-02-guarded-live-draft-clear -->

### Result

- The authenticated draft-clear/v1 route shares the prompt record lock and
  verifies a one-line edit before reporting an empty composer.
- Refusals preserve the final recheck for replay. A failed capture invalidates
  earlier evidence even when the draft matched at admission.

### Why / context

- A launch incarnation can stay the same while a person replaces the draft.
  Compare the exact draft fingerprint and preserve an unfinished claim even
  when only the cursor may have moved.

### Evidence

- Synthetic Claude and Codex HTTP fixtures exercise changed text, interrupted
  navigation, readback, receipt replay and both prompt lock orders.
- Claude fixtures cover empty and failed rechecks and show why an apparently
  empty composer can still contain trailing ASCII spaces.

### Links

- Refs #2691
