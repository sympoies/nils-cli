## 2026-12-11 - Signal transcript changes through history streams
<!-- devlog-id: 2026-12-11-issue-2514-history-change-stream -->

### Result

- Added bearer-authenticated change streams for exact Claude and Codex history
  identities.

### Why / context

- Consumers can refresh normalized history after a change or reconnect without
  a fixed polling loop.

### Evidence

- Focused serve tests cover bearer and identity checks, partial writes,
  replacement, rotation, truncation, reconnect, capacity and unsupported
  providers.

### Links

- <https://github.com/sympoies/nils-cli/issues/2514>
