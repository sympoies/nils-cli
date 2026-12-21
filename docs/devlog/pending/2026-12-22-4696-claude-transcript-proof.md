## 2026-12-22 - Confirm keyed Claude prompts from transcript history
<!-- devlog-id: 2026-12-22-4696-claude-transcript-proof -->

### Result

- Keyed Claude attempts retain a transcript baseline before paste. Lookup and
  same-key replay can confirm a later exact whole user turn and bind the
  history row after a lost acknowledgement or daemon restart.

### Why / context

- An uncertain receipt needs durable provider proof so recovery can keep the
  original request key consumed.

### Evidence

- Synthetic transcript fixtures cover whole-turn matching, discontinuity,
  ambiguous rows, restart replay, and late submit publication.

### Links

- <https://github.com/sympoies/nils-cli/issues/4696>
