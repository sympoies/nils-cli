## 2026-12-17 - agent-session: match lineage roots and auth owners by session identity
<!-- devlog-id: 2026-12-17-issue-4836-lineage-identity -->

### Result

- Board --root membership and subtree counts match a root by (session_id,
  created_at); a session reusing an id with a new created_at is a different
  root.
- An auth incident is not routed to a local session that reuses the owner id
  with a different created_at; it reports owner_unavailable.

### Why / context

- Step 1 of #4836: readers matched lineage references by id only, so a
  history-resumed session with the same id was taken for the old parent or
  root.

### Evidence

- New board integration test and auth escalation unit test failed before the
  fix and pass after; scripts/ci/nils-cli-checks-entrypoint.sh --local-fast
  passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/4836>
