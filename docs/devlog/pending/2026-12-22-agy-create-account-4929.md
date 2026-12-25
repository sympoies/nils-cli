## 2026-12-22 - Select an agy account on session creation
<!-- devlog-id: 2026-12-22-agy-create-account-4929 -->

### Result

- Fresh CLI, Console and HTTP starts bind an exact nickname on the destination
  and refuse exhausted or unverified usage before ACP.
- `start --agy-account` is removed. `--account` is the only account selector for
  a fresh agy start.

### Why / context

- The destination owns the isolated access-only home. Sharing usage parsing
  with agy-cli keeps the same window semantics without consulting the default
  login.
- The admission check shares the 20-second usage limit of agy-cli. With the
  3 seconds of the other probes, a busy host refused healthy accounts.

### Evidence

- Synthetic HTTP, CLI and relay tests passed, as did all agy-cli tests. A
  usage read of 4 seconds was refused before the shared limit and is admitted
  with it.

### Links

- <https://github.com/sympoies/nils-cli/issues/4929>
