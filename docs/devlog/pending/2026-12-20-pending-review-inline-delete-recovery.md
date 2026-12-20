## 2026-12-20 - Recover an own pending review whose snapshot is incomplete
<!-- devlog-id: 2026-12-20-pending-review-inline-delete-recovery -->

### Result

- pr pending-review delete accepts --confirm-inline-content-loss with
  --expected-inline-comments <count> and then deletes an own pending review
  that has inline draft comments.
- The provider inline-comment count must equal the confirmed count. Head,
  commit, body, author identity, lease and absence read-back guards are
  unchanged, and the review is never submitted.

### Why / context

- A file-level draft thread outside the diff can report an anchor that differs
  from its review thread. inspect then fails with review_snapshot_incomplete,
  so discard has no snapshot digest and delete refused inline comments: no
  typed route could clear the draft.
- delete reads no comment anchors. A count-bound confirmation on it is smaller
  than a partial-snapshot digest and keeps the existing safety contract.

### Evidence

- Integration tests use a fixture whose file thread anchor differs from the
  draft: inspect fails, an unconfirmed or stale-count delete is refused without
  mutation, the confirmed delete succeeds, and another actor's review is
  refused.

### Links

- <https://github.com/sympoies/nils-cli/issues/4986>
