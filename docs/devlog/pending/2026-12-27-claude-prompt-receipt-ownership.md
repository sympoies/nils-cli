## 2026-12-27 - Keep Claude prompt confirmations tied to one attempt
<!-- devlog-id: 2026-12-27-claude-prompt-receipt-ownership -->

### Result

- Claude receipt lookup and settlement leave an ambiguous same-text turn
  unbound even when nobody queried the earlier request. A separate queue
  sighting can still confirm the current paste.

### Why / context

- A queued prompt can become a user turn after a later dispatch. A resend
  without a request ID also needs a durable transcript position because the
  next paste replaces the current input record.
- A matching attachment can consume the queued message. Reading earlier
  rows up to the next dispatch keeps a long assistant response from hiding
  a turn that already consumed it.
- A first send can predate the transcript file. A missing baseline or an
  interrupted scan only blocks a later turn if there is evidence that the
  earlier send was queued.

### Evidence

- Synthetic transcript rows reproduced both false confirmations before the fix.
  Four review regressions also failed before the repair. All fifteen ownership
  tests passed afterward, including single queued and direct deliveries.
- Five direct deliveries returned `unknown` before the final repair. Three
  had no earlier baseline, one crossed a compaction boundary and one
  followed an oversized row.

### Links

- <https://github.com/sympoies/nils-cli/issues/5357>
