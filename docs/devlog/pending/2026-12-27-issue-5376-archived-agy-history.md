## 2026-12-27 - Keep archived agy conversations in History
<!-- devlog-id: 2026-12-27-issue-5376-archived-agy-history -->

### Result

- History lists archived agy conversations and reads their transcripts with the
  same history ID and bearer requirement.

### Why / context

- Archive removes the managed session directory and its private shell ledger.
  The provider transcript survives, but its location depends on the launch
  account. The private archive now retains the verified home so History never
  has to search unrelated conversations.

### Evidence

- The archive route left the synthetic transcript intact. The initial listing
  returned zero rows. All 35 focused route and archive tests and 139 provider
  history tests passed after the fix.

### Links

- <https://github.com/sympoies/nils-cli/issues/5376>
