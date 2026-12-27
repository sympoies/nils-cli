## 2026-12-27 - Preserve the bound account across history resume
<!-- devlog-id: 2026-12-27-issue-5253-history-account -->

### Result

- Claude and Codex resume with the archived account name. Unavailable accounts
  stop the launch. The response distinguishes a known host login from an
  unknown original account.

### Why / context

- A provider conversation ID alone cannot identify the account that should
  receive usage. Archive only its name and resolve it with the local broker
  before launch.

### Evidence

- The HTTP regression returned a null Claude selection before the fix. All 13
  console resume integration tests passed after the fix, including Codex,
  unavailable, corrupt, default and unknown account cases.

### Links

- <https://github.com/sympoies/nils-cli/issues/5253>
