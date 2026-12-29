## 2026-12-29 - Verify direct user publishers in GitHub review handoffs
<!-- devlog-id: 2026-12-29-forge-handoff-user-publishers -->

### Result

- A reader can verify a direct user comment against the installed publisher
  policy by exact repository node ID and numeric user ID. App comments still
  require an actor and App pair.

### Why / context

- Repository permission levels cannot establish the same trust as a comment
  author association. User pins require explicit null App attribution and must
  be revoked when authority changes.

### Evidence

- Focused handoff and identity tests reproduced the missing policy support and
  passed with matching handoffs, rejected forged records and a denied publisher
  read.

### Links

- <https://github.com/sympoies/nils-cli/issues/4990>
