## 2026-12-28 - Document agy quota capture, serve-prompt quota refusal and agy history paging
<!-- devlog-id: 2026-12-28-issue-5111-agy-docs-leftovers -->

### Result

- agy-provider-design.md records the 2026-12-25 production capture of the quota
  warning and end_turn order and marks the background-command order as
  loopback-only. serve-prompt-v1.md names the agy-quota-exhausted refusal with
  details.resets_at and the queued shell input row that can stay without an
  output row. docs/releases/v1.47.18.md gains the two published #5357 texts.
  serve-history-v1.md documents bound agy discovery, unsafe and missing
  transcripts, oversized and incomplete paging, and forward polling rules, with
  the older-page case above 16 MiB as a known limitation.

### Why / context

- The fixes for #5111 and #5347 were released, but the design docs and the
  v1.47.18 file on main still described the quota order as uncaptured, omitted
  the serve-prompt and history paging behavior, and lacked the #5357 exception
  that the published release page already carried.

### Evidence

- Checked every statement against the current source on origin/main:
  agy/turn/quota.rs, send/agy_send.rs, serve/prompt_receipts/agy_shell.rs,
  provider_history/agy.rs, provider_history/history_images.rs and serve.rs
  error mapping. The published v1.47.18 body was compared line by line with the
  file on main; only the two #5357 additions differ outside the generated
  pull-request list.

### Links

- <https://github.com/sympoies/nils-cli/issues/5111>
- <https://github.com/sympoies/nils-cli/issues/5357>
- <https://github.com/sympoies/nils-cli/issues/4645>
