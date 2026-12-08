## 2026-12-09 - Guarded Claude send accepts image labels with a collapsed text placeholder
<!-- devlog-id: 2026-12-09-issue-4525-image-collapsed-paste -->

### Result

- The composer proof for an image-path prompt now also accepts contiguous image
  labels followed by exactly one counted pasted-text placeholder whose line
  count equals the remainder's line breaks, and the guard presses Enter for it.
  Every other composer shape stays fail-closed.

### Why / context

- Claude collapses a multi-line remainder after image paths into a placeholder,
  so the literal-text proof failed and the draft was left unsubmitted. The
  placeholder's K counts line breaks, so four lines show +3. A placeholder next
  to image labels also tripped the guard's own adjacent-input refusal, so both
  checks changed.

### Evidence

- Red-then-green unit and prompt/v2 tests with fake tmux composers: two images
  plus four lines submits once; wrong K, non-contiguous labels, wrong image
  count, trailing text and a second placeholder press no Enter. attempt
  status/recover do not cover prompt/v2: keyed claims come only from CLI send,
  and recover refuses opaque placeholders by design.

### Links

- <https://github.com/sympoies/nils-cli/issues/4525>
