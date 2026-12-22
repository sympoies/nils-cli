## 2026-12-22 - Review Claude Code 2.1.354 for native session notices
<!-- devlog-id: 2026-12-22-review-claude-code-2-1-354-for-native-session-notices-18f36f1dba1a370c-169fc0 -->

### Result

- The notice module can attach through Claude Code 2.1.354. Remote permission
  decisions remain limited to 2.1.317.

### Why / context

- Notice delivery checks plugin attribution and transcript confirmation. It
  does not validate the separate PermissionRequest decision contract.

### Evidence

- The launch test reproduced the refusal on 2.1.354 before the change. All 27
  guarded_send Claude notice cases passed after it, including refusal on
  2.1.355.

### Links

- <https://github.com/sympoies/nils-cli/issues/5054>
