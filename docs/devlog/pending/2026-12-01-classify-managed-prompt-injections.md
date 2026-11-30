## 2026-12-01 - Classify managed prompt injections
<!-- devlog-id: 2026-12-01-classify-managed-prompt-injections -->

### Result

- Add capability-scoped one-shot prompt classification for managed input
  delivery.

### Why / context

- Hooks need to distinguish recorded injections from other prompt bytes.

### Evidence

- Focused session input classification and mailbox wake tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/4309>
