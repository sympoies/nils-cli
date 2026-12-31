## 2026-12-31 - Verify reverse evidence for deletions and non-production reviews
<!-- devlog-id: 2026-12-31-reverse-check-comparisons -->

### Result

- Both merge routes verify deleted production paths against the merge base and
  require continued absence. A changed test alone binds an existing production
  file.
- An assigned review can record a separate reverse-check exemption when neither
  production nor a surviving test changed. Deleted tests require an
  explanation.

### Why / context

- A head-only file check stranded valid high-tier reviews. The merge provider
  must distinguish absence from incomplete reads without relying on the
  reviewer environment.

### Evidence

- Synthetic direct and queued merges reproduced the refusals before the fix.
  The suite checks rename endpoints, intermediate restoration, false
  exemptions, stale blobs, deleted test coverage and statistics.

### Links

- <https://github.com/sympoies/nils-cli/issues/5250#issuecomment-8239859617>
- <https://github.com/sympoies/nils-cli/pull/5606>
