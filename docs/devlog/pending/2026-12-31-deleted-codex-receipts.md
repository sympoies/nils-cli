## 2026-12-31 - Keep deleted Codex receipts separate from resume authority
<!-- devlog-id: 2026-12-31-deleted-codex-receipts -->

### Result

- Added private staged receipt storage, independent registry and stopped-broker
  checks, and bounded expiry cleanup. Deletion and resume admission remain
  unchanged.

### Why / context

- A retained rollout or a digest supplied by a receipt cannot authenticate the
  deleted source. A staged file must remain harmless if deletion never commits.

### Evidence

- The synthetic service sweep left an expired unpublished receipt on disk
  before this change. The regression test checks removal after the first
  maintenance tick.

### Links

- <https://github.com/sympoies/nils-cli/issues/5315>
