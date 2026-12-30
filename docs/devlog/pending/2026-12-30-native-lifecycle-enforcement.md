## 2026-12-30 - Guard native session lifecycle mutations
<!-- devlog-id: 2026-12-30-native-lifecycle-enforcement -->

### Result

- Integrated host policy, record classification, parent clearing, and replay
  across CLI and HTTP start, parent change and close. Enforcement defaults to
  off.

### Why / context

- Managed operations need fresh authority evidence and local checks under the
  native locks before an effect.

### Evidence

- Focused synthetic lifecycle, replay, admission and recovery tests

### Links

- Refs #4883
