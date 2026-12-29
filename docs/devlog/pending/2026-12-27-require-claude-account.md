## 2026-12-27 - Require an account for managed Claude launches on opted-in hosts
<!-- devlog-id: 2026-12-27-require-claude-account -->

### Result

- The destination can set `require_claude_account` in `admission.json`. Unbound
  managed launches return `claude-account-required` before session creation or
  restart.

### Why / context

- A configured broker or profile directory alone cannot identify the account to
  use. Recorded and broker-selected accounts retain their existing launch
  paths.

### Evidence

- Synthetic CLI, HTTP and Console fixtures exercise refusal, replay, saved
  account reuse and disabled policy behavior.

### Links

- <https://github.com/sympoies/nils-cli/issues/5323>
