## 2026-12-27 - Keep delivery attribution when a transcript repeats a prompt
<!-- devlog-id: 2026-12-27-archive-prompt-origins -->

### Result

- Claude and Codex prompt capture records the delivery channel, optional sender
  or Telegram message id. A daemon advertises support before clients send the
  field.

### Why / context

- An imported prompt can predate its live row. Choosing only by time lost the
  delivery label, and consuming the classification record would have changed
  input admission evidence.

### Evidence

- Synthetic provider and HTTP fixtures exercise repeated prompts, receipt
  replay, transcript ordering and independent classification.

### Links

- Refs #4731
