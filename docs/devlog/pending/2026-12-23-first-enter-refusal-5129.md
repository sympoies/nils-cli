## 2026-12-23 - Prove a prompt unsent when its first Enter is refused
<!-- devlog-id: 2026-12-23-first-enter-refusal-5129 -->

### Result

- A guarded send reports `not_sent: true` when the last admission check refuses
  its first Enter and the cleanup then deletes the pasted text. Its claim reads
  back as `not_submitted`, so the caller can deliver the prompt under a new key.
- Without that proof, the claim reads back as `unknown`. This covers a retry
  Enter, a paste that cannot be removed and a composer that was already empty.
- `paste_removed` tells the last case apart: a person at the terminal may have
  submitted the prompt. Structured prompts now need the same proof.

### Why / context

- The claim was marked as dispatched before that check ran. A waiting provider
  hook then produced a prompt that was pasted, removed and never submitted, but
  looked the same as one that an earlier Enter may have submitted.
- Keeping the hook ingress lock from the paste until Enter was considered and
  dropped. `--require-idle` and the permission check read that lock to see that
  the session has just become busy or asks a question.

### Evidence

- On the base, the first-Enter test failed because `not_sent` was missing. On
  the first version of the fix, the terminal-Enter test failed because
  `not_sent` was reported for a submitted prompt.

### Links

- <https://github.com/sympoies/nils-cli/issues/5129>
