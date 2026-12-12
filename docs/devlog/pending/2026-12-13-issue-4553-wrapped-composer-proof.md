## 2026-12-13 - Guarded send proves a wrapped composer before Enter
<!-- devlog-id: 2026-12-13-issue-4553-wrapped-composer-proof -->

### Result

- An empty-admitted claude send whose composer wrapped over multiple rows now
  proves the wrapped logical text reproduces the pasted text before Enter; a
  composer holding different input, or one that cannot be read, is refused
  instead of receiving Enter.
- Three exact reads cover the legitimate multi-row shapes, each gated by the
  break evidence: indented rows joined by one space (a word wrap, which leaves
  the pre-break row short because the next word did not fit), the same rows
  joined by a newline (a multiline paste), and the rows concatenated verbatim
  with the two-space layout prefix stripped (a terminal hard wrap, whose filled
  pre-break row consumed no space); trailing padding is not input.
- A paste that differs from a hard-wrapped composer by the one space a word
  wrap would have consumed is refused: a filled non-final row is the evidence
  of a hard break, so the space-joined read is not a read of that break.

### Why / context

- The unguarded send path pressed Enter as soon as the composer observation
  reported a multi-row region, so input that appeared between the empty
  admission and Enter went undetected on that path.
- A long single-line paste legitimately wraps over rows, so the fix proves the
  logical text against the pasted text rather than refusing every multi-row
  composer.

### Evidence

- Pre-fix red recorded with test-first-evidence: the foreign and unreadable
  wrapped fixtures reached Enter instead of being refused.
- Post-fix the wrapped-composer fixtures and the real-tmux send tests for
  multiline text, hard wrap, swallowed Enter, queued and stuck prompts pass.
- Review repair: the hard-wrap fixtures failed first - an identical hard-wrapped
  paste was refused and a paste differing by one wrap space was accepted - and
  pass after the prefix-stripped verbatim read and the filled-row break gate.

### Links

- Issue: <https://github.com/sympoies/nils-cli/issues/4553>
