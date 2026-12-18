## 2026-12-19 - Launch agy with full access only
<!-- devlog-id: 2026-12-19-remove-agy-restricted-profile -->

### Result

- Removed the agy restricted launch profile and the --agy-profile start flag;
  direct starts and Console creation launch agy acp --stdio in default mode.
- Removed the restricted-only command allowlist, inbox-read approval and
  session-scoped delivery MCP tool.

### Why / context

- The owner decided agy launches with full permissions like the Claude and
  Codex providers, and the Console create path depends on it.

### Evidence

- agy unit and integration tests cover the single mode, the unknown
  --agy-profile argument, serve create and resume of records that carry a
  former profile value.

### Links

- <https://github.com/sympoies/nils-cli/issues/4923>
