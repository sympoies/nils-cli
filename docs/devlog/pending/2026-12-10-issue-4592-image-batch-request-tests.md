## 2026-12-10 - Pin the batched source-image request and head-blob binding in tests
<!-- devlog-id: 2026-12-10-issue-4592-image-batch-request-tests -->

### Result

- The review-handoff gh stub now answers a batched source-image read only for
  the expected merge base, head and per-file paths (a rename reads its base
  side from the previous path); any other request falls back to the per-file
  read, which the call-count tests detect.
- A new integration test feeds one batch with a self-consistent head blob that
  is not the PR file-list blob and altered text under the genuine oid, and
  asserts exactly those two files take the per-file read while the run ends
  reviewed.

### Why / context

- The testing-lens review of PR 4594 found that dropping the head-blob binding,
  reading base images at the base tip instead of the merge base, or reading a
  rename base side from its head path left every test green.

### Evidence

- Each of those three image_batch.rs mutations now fails the call_budget
  integration tests; production code is unchanged.

### Links

- <https://github.com/sympoies/nils-cli/issues/4592>
- <https://github.com/sympoies/nils-cli/pull/4594>
