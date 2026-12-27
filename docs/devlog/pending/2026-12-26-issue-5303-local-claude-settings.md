## 2026-12-26 - Isolate local Claude settings by session
<!-- devlog-id: 2026-12-26-issue-5303-local-claude-settings -->

### Result

- Custom endpoint launches use private settings and keep the same history root
  on restart.

### Why / context

- Saving a model or effort could otherwise change the settings of a user or a
  broker account.

### Evidence

- The fake provider changed ordinary files before the fix. Direct, Console,
  linked settings and restart fixtures now pass.

### Links

- <https://github.com/sympoies/nils-cli/issues/5303>
