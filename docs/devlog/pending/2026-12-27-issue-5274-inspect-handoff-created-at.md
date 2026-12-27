## 2026-12-27 - Report the handoff record time in review-handoff inspect
<!-- devlog-id: 2026-12-27-issue-5274-inspect-handoff-created-at -->

### Result

- forge-cli pr review-handoff inspect JSON reports handoff_created_at beside
  handoff_digest: the provider creation time (RFC 3339, UTC) of the comment
  holding that record, null when there is no handoff record or its creation
  time cannot be read. The field is inspect-only; assign, surrender, recover
  and check output is unchanged.

### Why / context

- Consumers deriving a pickup time from the assignment event had to look up the
  matching comment themselves even though the reader already resolves the
  handoff comment time for the publication check (sympoies/nils-cli#5274).

### Evidence

- New integration tests pin the assignment time against a later tip
  observation, the null case without a handoff record, and the surrender record
  time; the existing call-budget tests pass unchanged because no extra provider
  call backs the field.

### Links

- <https://github.com/sympoies/nils-cli/issues/5274>
