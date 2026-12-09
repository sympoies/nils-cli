## 2026-12-08 - agy slices cite capability inventory rows
<!-- devlog-id: 2026-12-08-issue-4391-agy-slice-inventory-deps -->

### Result

- Each agy implementation slice (N3 launch, N4 idle/interrupt, N5 guarded send,
  N6 mailbox wake, N7 transcript read, N8 resume, N9 deferred write-capable)
  now cites the capability-inventory rows it depends on in the provider design,
  with the unknown and not-supported rows marked and the operation each slice
  withholds
- Folded the #4491 review gate-5 wording fix: the inventory gate summary now
  ties the design's prior-writer-detection term to row 9's writer-lock verdict
  instead of mixing the two terms

### Why / context

- #4391 acceptance requires that each implementation slice cite the rows it
  depends on; the inventory record requires that each later implementation
  slice must cite the inventory rows it depends on
- The merged #4491 devlog entry stated that requirement in the present tense;
  merged fragments are immutable, so this new entry records it in the reworded
  future form and adds the citations it calls for

### Evidence

- bash scripts/ci/nils-cli-checks-entrypoint.sh --docs-only

### Links

- <https://github.com/sympoies/nils-cli/issues/4391>
