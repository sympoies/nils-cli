## 2026-12-22 - Preview lifecycle decisions in one read-only batch
<!-- devlog-id: 2026-12-22-preview-lifecycle-decisions-in-one-read-only-batch-18f356d7713b240b-2e23c5 -->

### Result

- agent-session lifecycle-decide returns correlated decisions for explicit
  times and action-bound observations.

### Why / context

- Building the required checks independently of the samples keeps partial
  inspections from becoming eligible. Preview inputs cannot supply grants or
  receipts.

### Evidence

- An isolated CLI assertion failed on the original command surface. Mixed and
  reordered batches then matched direct evaluator calls, including an offline
  source.

### Links

- <https://github.com/sympoies/nils-cli/issues/4882>
