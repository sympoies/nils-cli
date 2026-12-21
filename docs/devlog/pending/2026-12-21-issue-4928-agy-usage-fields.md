## 2026-12-21 - Report agy context usage from captured ACP usage updates
<!-- devlog-id: 2026-12-21-issue-4928-agy-usage-fields -->

### Result

- The agy bridge captures the provider's ACP usage_update frames and persists
  the latest bounded used/size facts as a private per-session snapshot bound to
  the conversation id.
- Context usage now projects agy rows from that snapshot with the new
  agy-usage-update source; missing, corrupt, foreign-bound or unbounded
  snapshots stay explicitly absent.

### Why / context

- agy has no provider transcript for a fresh conversation, so the usage_update
  frames the provider pushes around session/new are the only context and token
  source; without capture the fields stayed unknown even when the provider
  reported them.

### Evidence

- Two context-usage suite assertions failed on the pre-change revision and are
  recorded test-first; they pass with the capture, and a bridge-harness test
  emits the sanitized captured frame inside the handshake window and observes
  the projected facts.

### Links

- <https://github.com/sympoies/nils-cli/issues/4928>
