## 2026-12-09 - Submit a Claude image composer with a smaller count or wrapped rows
<!-- devlog-id: 2026-12-09-issue-4525-image-composer-settle -->

### Result

- A guarded Claude send of image paths plus long text no longer stays
  unsubmitted when the composer collapses the text into a placeholder that
  counts fewer extra lines than the text has line breaks. The label proof now
  accepts exactly one placeholder whose count is at least one and at most the
  line breaks of the remainder, and reads the composer until two consecutive
  reads agree before Enter, within a bounded budget. A composer a narrow pane
  wraps over indented continuation rows, including a break inside an image
  label, is read as one logical input (rows joined by one space) before the
  labels are matched. The Enter guard likewise judges a paste marker split
  over rows as one marker, so a wrapped composer that fails the proof is
  refused instead of receiving Enter.

### Why / context

- The proof required the count to equal the line breaks exactly and read the
  composer once, and only read a one-row composer. Any other count, a composer
  still rendering, or a wrap onto a second row left the prompt pasted and
  unsubmitted with an unobservable remainder. Earlier sends at the same narrow
  width submitted only because the wrap happened to split the placeholder text
  across rows, which the guard did not recognize as a placeholder, so an
  unproven split-marker composer could also reach Enter. The original
  receipt body was not retained; the cause of the differing count is
  unconfirmed.

### Evidence

- New tests failed before the change (stuck composer shape accepted; settle
  needing two agreeing reads; a wrapped composer submitted once through the
  serve path, which first returned an unknown outcome with no Enter) and pass
  after it; a zero count and a count above
  the line-break number stay refused, as do extra text, extra placeholders and
  non-contiguous labels.

### Links

- <https://github.com/sympoies/nils-cli/issues/4525>

### Follow-ups

- Confirm on a live Claude session that repeated sends of the same images and
  text all submit.
