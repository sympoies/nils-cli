## 2026-12-03 - Restore guarded wakes when native notices are unavailable
<!-- devlog-id: 2026-12-03-idle-native-notice-wake -->

### Result

- Allow a guarded mailbox wake when native module readiness is unavailable and
  expose delayed queue diagnostics.

### Why / context

- A module directory alone can persist while native notice readiness is
  unavailable; independent idle and submission guards remain required.

### Evidence

- Synthetic idle and working provider fixtures exercise guarded dispatch.

### Links

- <https://github.com/sympoies/nils-cli/issues/4452>

### Follow-ups

- Track invalidated idle-ready boundary recovery in #4453.
