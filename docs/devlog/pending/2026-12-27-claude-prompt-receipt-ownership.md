## 2026-12-27 - Keep Claude prompt confirmations tied to one attempt
<!-- devlog-id: 2026-12-27-claude-prompt-receipt-ownership -->

### Result

- Claude receipt lookup and settlement leave an ambiguous same-text turn
  unbound. A separate queue sighting can still confirm the current paste.

### Why / context

- A queued prompt can become a user turn after a later dispatch. A resend
  without a request ID also needs a durable transcript position because the
  next paste replaces the current input record.

### Evidence

- Synthetic transcript rows reproduced both false confirmations before the fix.
  All eleven ownership tests passed afterward, including single queued and direct
  deliveries.

### Links

- <https://github.com/sympoies/nils-cli/issues/5357>
