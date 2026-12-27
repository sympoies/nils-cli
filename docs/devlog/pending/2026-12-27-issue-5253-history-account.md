## 2026-12-27 - Preserve the bound account across history resume
<!-- devlog-id: 2026-12-27-issue-5253-history-account -->

### Result

- Claude and Codex resume with the archived account name. Unavailable accounts
  stop the launch. The response distinguishes a known host login from an
  unknown original account. An invalid binding stops archive before it
  writes metadata or removes the session record.

### Why / context

- A provider conversation ID alone cannot identify the account that should
  receive usage. Archive only its name and resolve it with the local broker
  before launch. Display values hide the difference between an absent binding
  and an invalid one, so archive checks the stored binding directly.

### Evidence

- The HTTP regression returned a null Claude selection before the fix.
  Changing the binding schema version also reproduced a silent host-login
  archive for both providers. All 15 console resume tests passed, including
  the two HTTP 422 cases that check record retention and archive absence.

### Links

- <https://github.com/sympoies/nils-cli/issues/5253>
