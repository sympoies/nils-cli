## 2026-12-23 - Prove a prompt unsent when its first Enter is refused
<!-- devlog-id: 2026-12-23-first-enter-refusal-5129 -->

### Result

- A guarded send reports `not_sent: true` when the last admission check refuses
  its first Enter and the composer is empty afterwards. Its claim reads back as
  `not_submitted`, so the caller can deliver the prompt under a new key.
- A refusal before a retry Enter stays `unknown`.

### Why / context

- The claim was marked as dispatched before that check ran. A waiting provider
  hook then produced a prompt that was pasted, removed and never submitted, but
  looked the same as one that an earlier Enter may have submitted.
- The mark is limited to this check, because the composer was verified right
  before it. For other refusals, a person at the terminal could have submitted
  the visible prompt.

### Evidence

- The first-Enter test failed before the change because `not_sent` was missing.
  The retry-Enter test passes with the old and the new code.

### Links

- <https://github.com/sympoies/nils-cli/issues/5129>
