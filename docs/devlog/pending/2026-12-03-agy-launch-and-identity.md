## 2026-12-03 - Bind restricted agy ACP launches to managed sessions
<!-- devlog-id: 2026-12-03-agy-launch-and-identity -->

### Result

- Start agy 1.5.22 under the managed runtime and expose a read-only pane and
  bound conversation identity.

### Why / context

- The bridge verifies the restricted ACP mode and holds a conversation lease
  because the provider allows concurrent writers.

### Evidence

- Use a fake ACP child to exercise policy, peer and incarnation refusals, serve
  reconnect, bounded frames and verified teardown.

### Links

- <https://github.com/sympoies/nils-cli/issues/4392>
