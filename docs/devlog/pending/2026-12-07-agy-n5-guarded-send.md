## 2026-12-07 - agy guarded send slice
<!-- devlog-id: 2026-12-07-agy-n5-guarded-send -->

### Result

- Guarded literal text with one Enter is dispatched to an idle managed agy
  session as one session/prompt through the bridge; the bridge loop is the
  single writer, so a concurrent second sender is refused as busy before any
  write
- A refusal before the write keeps the claim reusable; a write without provider
  evidence of its turn keeps the consumed claim as send-native-unconfirmed

### Why / context

- The provider does not refuse two writers and loses one turn, so agent-session
  serializes writes itself; wake, unguarded, slash and structured prompts stay
  withheld

### Evidence

- cargo nextest run -p nils-agent-session --lib agy::send_tests (fake stdio
  provider, synthetic rows); real agy smoke is left to the tester
