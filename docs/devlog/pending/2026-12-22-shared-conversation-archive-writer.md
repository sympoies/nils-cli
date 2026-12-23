## 2026-12-22 - Share conversation archive writes across live capture and transcript import
<!-- devlog-id: 2026-12-22-shared-conversation-archive-writer -->

### Result

- Claude and Codex turns use the v1 archive, with opt-in mail and notices and
  verified monthly close in the library.

### Why / context

- Activity events deliberately discard text. A separate bounded stdin
  projection preserves that boundary, and one locked append path prevents a
  late import from reopening a closed month.

### Evidence

- Disposable Claude and Codex probes each produced one human and one final row.
  The fixture suite checked keys, UTC close eligibility, late frames and
  compressed search.

### Links

- <https://github.com/sympoies/nils-cli/issues/4730>
