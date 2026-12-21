## 2026-12-22 - Select an agy account on session creation
<!-- devlog-id: 2026-12-22-agy-create-account-4929 -->

### Result

- Fresh CLI, Console and HTTP starts bind an exact nickname on the destination
  and refuse exhausted or unverified usage before ACP.

### Why / context

- The destination owns the isolated access-only home. Sharing usage parsing
  with agy-cli keeps the same window semantics without consulting the default
  login.

### Evidence

- Synthetic HTTP, CLI and relay tests passed, as did all 53 agy-cli tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/4929>
