## 2026-12-29 - Exclude competing sends while Codex confirms a resume
<!-- devlog-id: 2026-12-29-codex-resume-input-fence -->

### Result

- A competing send now fails before input while the proxy binds the requested
  conversation.

### Why / context

- The proxy needs the record lock before it can reply. A separate descriptor
  lock protects the old composer through confirmation and releases on sender
  exit.

### Evidence

- The delayed proxy fixture recorded two pastes before the fix. It now records
  one paste and one Enter. Follow-up sends succeed after binding, timeout and a
  child exiting without cleanup.

### Links

- <https://github.com/sympoies/nils-cli/pull/5499>
