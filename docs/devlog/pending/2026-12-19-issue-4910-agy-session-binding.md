## 2026-12-19 - Bind agy sessions to a saved nickname and report nicknames uniformly
<!-- devlog-id: 2026-12-19-issue-4910-agy-session-binding -->

### Result

- A direct local agy start can run under one saved nickname's access-only
  environment, and `account show` now reports the exact and pending nickname
  in one shape for codex, claude and agy.

### Why / context

- Dispatchers need to pin an agy session to a named account without switching
  any live login, and to read the bound and pending nickname of a live session
  before retiring it.

### Evidence

- New unit tests cover exact-name resolution, refusal of renewable, expired,
  loose, linked and caller-home environments, flag admission, relaunch keeping
  the nickname, and the nickname projection for each provider.

### Links

- <https://github.com/sympoies/nils-cli/issues/4910>
