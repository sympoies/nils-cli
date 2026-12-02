## 2026-12-01 - Add usage-only Codex rate-limit reads
<!-- devlog-id: 2026-12-01-codex-usage-only -->

### Result

- Opt-in usage reads skip reset-credit details and report the not-queried
  state.

### Why / context

- Callers that need only usage windows can avoid one request per account while
  explicit resets retain full credit queries.

### Evidence

- Synthetic server tests cover request counts and credit states, including
  agent-session reset refreshes.

### Links

- <https://github.com/sympoies/nils-cli/issues/4335>
