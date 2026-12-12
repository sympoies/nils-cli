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
  with the two-space layout prefix stripped (a terminal hard wrap, whose break
  consumed no space; this read stands unless a short pre-break row proves a
  word wrap, so a terminal's own character-level wrap - whose continuation rows
  carry no layout prefix - is still proven exactly); trailing padding is not
  input.
- A paste that differs from a hard-wrapped composer by the one space a word
  wrap would have consumed is refused: a filled non-final row is the evidence
  of a hard break, so the space-joined read is not a read of that break.
- The same break evidence gates the newline-joined read: a hard break consumes
  neither a space nor a newline, so a multiline paste whose newline lands on a
  filled hard break is not proven by the row structure and is refused instead
  of matched.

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
- Full-suite verification caught a real-tmux regression in this repair: a
  terminal's own character-level wrap leaves continuation rows without the
  layout prefix, so the filled-row gate proved neither break type and refused a
  paste the verbatim read reproduces exactly. The verbatim read now stands
  unless a short pre-break row proves a word wrap, and the real-tmux
  swallowed-Enter regression test passes again with both hard-wrap fixtures.
- Review round 2: a multiline paste whose newline lands on a hard break was
  matched by the ungated newline-joined read (red fixtures recorded first for
  both reviewer shapes: the 78-x paste at its hard break and the short
  narrow-pane paste at its wrap). Both refusals are now proven by the filled-row
  break evidence, and the full guarded_send target passes with the whole suite
  re-run at the repaired head.
- The filled-row evidence measures the box rule's width, not the widest row:
  on a capture that trims padding, the longest row is filled to its own length
  by definition, so a rule-width measurement is what proves a break. The real
  pane corpus (Claude Code 2.1.296, `capture-pane -p -e -N -T`) shows the rule
  spanning the pane with composer rows padded to the same width, and the send
  fixtures' rules now span the pane they declare; the real-tmux queued and
  stuck multiline sends pass again under the measurement.

### Links

- Issue: <https://github.com/sympoies/nils-cli/issues/4553>
