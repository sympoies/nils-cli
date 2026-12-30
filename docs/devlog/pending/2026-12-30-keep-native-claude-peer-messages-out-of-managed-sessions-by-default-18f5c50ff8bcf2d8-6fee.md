## 2026-12-30 - Keep native Claude peer messages out of managed sessions by default
<!-- devlog-id: 2026-12-30-keep-native-claude-peer-messages-out-of-managed-sessions-by-default-18f5c50ff8bcf2d8-6fee -->

### Result

- Managed launches supply crossSessionInbound unless the caller chooses an
  inbound policy. Resume uses the original settings source.

### Why / context

- Native peer delivery bypasses mailbox receipts. Denying SendMessage would
  also affect communication with subagents and teammates.

### Evidence

- The provider argument fixture reproduced the missing policy alongside caller
  hooks and environment settings. See #5177 for live acceptance.
