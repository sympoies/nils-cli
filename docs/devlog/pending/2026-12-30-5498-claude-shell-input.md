## 2026-12-30 - Confirm Claude shell replies from fresh input rows
<!-- devlog-id: 2026-12-30-5498-claude-shell-input -->

### Result

- Keyed Claude `!` replies use the same transcript proof during POST, receipt
  lookup and settlement. Only one request can reserve an input row. Settlement
  never sends a recovery Enter for the command.

### Why / context

- Claude can start a command without starting a model turn. A busy session
  queues the command without its leading `!`, so the queue cannot identify the
  reply. The shared input recognizer exposes the full command before history
  display truncation.

### Evidence

- Synthetic HTTP tests reproduced unknown receipts on exact input and a false
  submission on plain text. All 13 focused shell tests passed with retries
  disabled after the fix.

### Links

- <https://github.com/sympoies/nils-cli/issues/5498>
