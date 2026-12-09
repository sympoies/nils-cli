## 2026-12-09 - Accept a Claude image composer whose paste placeholder counts fewer lines
<!-- devlog-id: 2026-12-09-issue-4525-image-composer-settle -->

### Result

- A guarded Claude send of image paths plus long text no longer stays
  unsubmitted when the composer collapses the text into a placeholder that
  counts fewer extra lines than the text has line breaks. The label proof now
  accepts exactly one placeholder whose count is at least one and at most the
  line breaks of the remainder, and reads the composer until two consecutive
  reads agree before Enter, within a bounded budget.

### Why / context

- The proof required the count to equal the line breaks exactly and read the
  composer once. Any other count, or a composer still rendering, left the
  prompt pasted and unsubmitted with an unobservable remainder. The original
  receipt body was not retained; the cause of the differing count is
  unconfirmed.

### Evidence

- New tests failed before the change (stuck composer shape accepted; settle
  needing two agreeing reads) and pass after it; a zero count and a count above
  the line-break number stay refused, as do extra text, extra placeholders and
  non-contiguous labels.

### Links

- <https://github.com/sympoies/nils-cli/issues/4525>

### Follow-ups

- Confirm on a live Claude session that repeated sends of the same images and
  text all submit.
