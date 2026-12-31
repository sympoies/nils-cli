## 2026-12-31 - Report the expired agy login when the front exits
<!-- devlog-id: 2026-12-31-agy-front-exit -->

### Result

- After a matched expiry the session stops if the front exits during renewal or
  reload. A later message can start a new worker. A live front still reloads
  and continues once from history after pending output is read.

### Why / context

- Starting another front could leave two providers running. The bridge now
  keeps the matched failure whether it observes child exit or loses the ACP
  connection first.

### Evidence

- Four synthetic wait and reload cases reproduced the provider-only error on
  main. They now check one initialization, one prompt, one command effect and
  the expired-login reason with and without a newer login. Both phases also
  cover exit mid-frame. A complete malformed frame keeps its protocol error.

### Links

- <https://github.com/sympoies/nils-cli/pull/5600>
- <https://github.com/sympoies/nils-cli/issues/5124>
