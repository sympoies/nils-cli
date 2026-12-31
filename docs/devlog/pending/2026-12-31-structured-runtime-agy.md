## 2026-12-31 - Share structured session admission and bridge control
<!-- devlog-id: 2026-12-31-structured-runtime-agy -->

### Result

- Session callers now select a structured runtime by record. The agy adapter
  supplies ACP events and keeps provider-specific policy. Console mode refusals
  preserve their exit class and reconcile as not created.

### Why / context

- A bridge can outlive its daemon. Its socket, strict control frames, binding
  and event identifiers must survive a daemon upgrade. An uncertain prompt
  retains its delivery claim even after the turn returns to idle.

### Evidence

- The bridge golden tests passed before and after extraction. The fake ACP
  contract exercised concurrent sends, interruption, writer exclusion and
  provider exit. The Console regression reproduced exit 1 and then verified all
  five mode refusal codes.

### Links

- <https://github.com/sympoies/nils-cli/issues/5208>
- <https://github.com/sympoies/nils-cli/issues/5278>
