## 2026-12-02 - Choose ACP for managed Antigravity CLI sessions
<!-- devlog-id: 2026-12-02-agy-provider-design-4365 -->

### Result

- Recorded the agy control surface, evidence gates, and implementation slices
  in [the provider
  design](../../crates/agent-session/docs/specs/agy-provider-design.md).

### Why / context

- ACP correlates prompts and permission requests within one managed writer.
  Restricted policy, transcript persistence, full idle, and resume parity are
  implementation gates.

### Evidence

- Antigravity CLI 1.5.22 root, ACP, and conversations help ran in an isolated
  home. The design uses the documented ACP and hook contracts.

### Links

- <https://github.com/sympoies/nils-cli/issues/4365>
