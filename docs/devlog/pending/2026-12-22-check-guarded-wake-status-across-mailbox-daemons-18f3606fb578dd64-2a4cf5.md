## 2026-12-22 - Check guarded wake status across mailbox daemons
<!-- devlog-id: 2026-12-22-check-guarded-wake-status-across-mailbox-daemons-18f3606fb578dd64-2a4cf5 -->

### Result

- A sender can query one remote message through the authenticated relay. The
  status contains only fixed codes and the exact addresses.

### Why / context

- Delivery confirms storage before the provider runs. A separate read can
  report an empty turn without replaying mail or exposing an operator audit.

### Evidence

- The two-daemon mailbox fixture checked matching identities, uniform denials,
  an unsupported relay, untrusted detail and the transition from a no-work
  wake to a drained mailbox.

### Links

- <https://github.com/sympoies/nils-cli/issues/5044>
