## 2026-12-29 - Defer Codex mailbox wakes across terminal resume
<!-- devlog-id: 2026-12-29-codex-resume-mailbox-wakes -->

### Result

- Queued wakes wait for confirmation. A claimed wake refused before dispatch
  can retry its generation on the active conversation.

### Why / context

- The claim and native write each hold the record lock, but the control queue
  separates them. Rechecking the resume lock at both boundaries lets the proxy
  bind without admitting input to the previous conversation.
- A lost acknowledgement can follow a successful write. Only a proven refusal
  releases the attempt for retry.

### Evidence

- Three regressions reproduced two old-thread writes and a parked generation.
  All 118 focused switch, mailbox and control tests then passed.

### Links

- <https://github.com/sympoies/nils-cli/pull/5499>
