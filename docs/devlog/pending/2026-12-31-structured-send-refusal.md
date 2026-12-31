## 2026-12-31 - Retry structured sends after a proven pre-write refusal
<!-- devlog-id: 2026-12-31-structured-send-refusal -->

### Result

- A structured retry verifies the exact claim under the session record lock and
  persists unknown before dispatch. Terminal sends and uncertain writes keep
  their claims.

### Why / context

- A login can expire between preparation and the bridge write. A deferred
  mailbox generation has only one key. Keeping the file preserves the
  not_submitted result until retry.

### Evidence

- A scripted login expiry reproduced the lost key. The same key, the same
  mailbox generation and two concurrent retries each produced one provider
  prompt after recovery.

### Links

- <https://github.com/sympoies/nils-cli/pull/5608>
