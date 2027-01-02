## 2026-12-31 - Show pending agy questions on the open turn
<!-- devlog-id: 2026-12-31-agy-question-signal -->

### Result

- A pending ask_question call requests clarification without admitting a new
  prompt or supplying an answer.

### Why / context

- agy 1.6.4 sent text and tool updates without requesting permission. In a
  managed agy 1.6.6 session the turn appeared to be working for over 20
  minutes.

### Evidence

- Replaying the recorded updates left the tracker active and able to arm
  interrupt. The missing attention assertion failed. The live interrupt refusal
  remains unexplained by those frames.

### Links

- <https://github.com/sympoies/nils-cli/issues/5182>
