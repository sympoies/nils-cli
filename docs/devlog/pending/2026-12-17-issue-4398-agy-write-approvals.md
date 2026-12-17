## 2026-12-17 - agy approves in-workspace write requests (N9)
<!-- devlog-id: 2026-12-17-issue-4398-agy-write-approvals -->

### Result

- The restricted agy bridge approves an `edit`, `delete` or `move` permission
  request with its single `allow_once` option only when every path in the
  request resolves, symbolic links followed, inside the workspace root or the
  private temporary directory.
- Outside paths, `..`, link escapes, unknown or mistyped input and more than
  one allow option are rejected, counted in `restricted_denial_count` and
  audited with a digest of the input only.

### Why / context

- Slice N9 of the agy provider line: the owner approved the write policy
  contract, so agy authors can edit their checkout without a general write
  grant. The profile stays `plan` with no client capabilities.

### Evidence

- Fake-provider tests on the request shape observed from agy 1.5.32 failed on
  main and pass now; execute approvals are unchanged.

### Links

- <https://github.com/sympoies/nils-cli/issues/4398>
