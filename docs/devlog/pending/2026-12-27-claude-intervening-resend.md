## 2026-12-27 - Keep turn ownership across intervening Claude sends
<!-- devlog-id: 2026-12-27-claude-intervening-resend -->

### Result

- Use the existing dispatch records to identify competing identical sends.
  Exclude stale queue entries before comparing fresh records.

### Why / context

- The most recent paste can hide an intervening resend. The original transcript
  bounds distinguish a competing resend from one that already contained the
  turn.

### Evidence

- Both three-send tests and the mixed stale and fresh queue test failed before
  the change and passed after it.

### Links

- <https://github.com/sympoies/nils-cli/pull/5347#pullrequestreview-6517995086>
