## 2026-12-22 - Pair agy tool summaries with consecutive transcript results
<!-- devlog-id: 2026-12-22-pair-agy-tool-summaries-with-consecutive-transcript-results-18f37cac83c804f4-309e8a -->

### Result

- Authenticated typed History pages include bounded tool summaries and paired
  results. Plain previews retain the tool names.

### Why / context

- agy planner steps have no native call IDs, and step indices can repeat.
  Planner offsets and call positions keep pairs stable across page directions.

### Evidence

- Four synthetic History regressions failed before the change and passed after
  it, including disclosure, truncation and repeated indices.

### Links

- <https://github.com/sympoies/nils-cli/issues/5036>
