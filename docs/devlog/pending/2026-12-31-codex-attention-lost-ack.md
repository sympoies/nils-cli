## 2026-12-31 - Keep unacknowledged Codex replies unknown after runtime exit
<!-- devlog-id: 2026-12-31-codex-attention-lost-ack -->

### Result

- With require_unblocked enabled, a stopped runtime no longer gives an
  unacknowledged prompt a submitted receipt.

### Why / context

- A queued client could discard a reply if runtime exit alone supplied native
  delivery proof.

### Evidence

- The keyed HTTP test returned 200 submitted before the fix and 500 unknown
  without proof afterward. The default request still returned 200 submitted.

### Links

- <https://github.com/sympoies/nils-cli/pull/5596>
