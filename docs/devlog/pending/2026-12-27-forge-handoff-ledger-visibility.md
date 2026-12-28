## 2026-12-27 - Distinguish unreadable review handoffs from absent assignments
<!-- devlog-id: 2026-12-27-forge-handoff-ledger-visibility -->

### Result

- Handoff inspection rejects incomplete comment reads and unverifiable
  assignment candidates. It uses one reader identity even under rate limiting.

### Why / context

- A publisher could read its own record while another viewer silently dropped
  it during publisher selection. A successful unassigned result then concealed
  a real assignment.

### Evidence

- A CLI fixture reproduced exit 0 instead of 69 without publisher policy. The
  same ledger produced reviewed generation 1 for both readers with the pinned
  publisher pair.

### Links

- <https://github.com/sympoies/nils-cli/issues/4990>
