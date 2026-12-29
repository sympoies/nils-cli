## 2026-12-29 - Confirm Codex resume after releasing the session lock
<!-- devlog-id: 2026-12-29-codex-send-switch-results -->

### Result

- Send refuses the Codex read-only conflict before writing input and confirms
  an app-server resume against the requested conversation.

### Why / context

- The proxy needs the same record lock to bind the resumed thread before
  replying to the terminal. Retrying Enter while holding it can replay a
  successful command.

### Evidence

- The send regression cases exercise the proxy response under contention and
  the wide and wrapped conflict banners from Codex 0.180.0.

### Links

- <https://github.com/sympoies/nils-cli/issues/5482>
