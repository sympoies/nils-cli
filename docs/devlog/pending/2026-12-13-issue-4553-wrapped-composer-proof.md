## 2026-12-13 - Guarded send proves a wrapped composer before Enter
<!-- devlog-id: 2026-12-13-issue-4553-wrapped-composer-proof -->

### Result

- An empty-admitted claude send whose composer wrapped over multiple rows now
  proves the wrapped logical text reproduces the pasted text before Enter; a
  composer holding different input, or one that cannot be read, is refused
  instead of receiving Enter.
- The logical text of a multi-row composer is read from the terminal itself:
  `capture-pane -J` rejoins wrapped rows and keeps the written trailing
  spaces, so in the joined capture a row break is the input's own newline and
  a space at a row edge is real input. No break has to be inferred from the
  padded row structure, where an indented word wrap, a hard break, and a real
  space at a wrap edge are the same bytes. Enter needs the joined read to
  reproduce the pasted text exactly; a capture that cannot be read exactly, or
  that holds different input, is refused - a false refusal is acceptable, a
  false accept is not.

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
- Review round 3 replaced the row-structure reads with the terminal's own
  join. An isolated tmux 3.6 probe showed a styled `-p -e -N -T` capture
  cannot tell a terminal wrap from a hard break: the wrap of one logical line
  `P` + two real spaces + `y` and an explicit newline with indentation are
  byte-identical rows, and a short row cannot establish a word wrap when both
  words fit. `-p -J` distinguishes them - it joins the wrap and preserves the
  two real spaces. The red fixtures for both reviewer shapes (the real-space
  wrap paste missing its two spaces; the wide short rows matched by a
  space-joined read of an input whose own newline separates them) were
  recorded against the previous head first; the joined read refuses both and
  still submits the paired exact pastes once. The send fixtures now model the
  terminal's own wrap geometry and what a `-J` capture reports for a stated
  pane. False-refusal classes that would need more heuristics (claude-drawn
  wraps, leading spaces on continuation rows, real trailing spaces against
  padding) are follow-up issue material, not this PR.
- Review round 4: a reviewer counterexample exposed a normalization gap in the
  joined read - the composer held `alpha` plus two real spaces plus a newline
  plus `beta` while the paste held the same text without the spaces, and the
  read trimmed spaces at every row end, so the dropped-space paste passed
  (a false accept). A tmux 3.6 probe confirmed `-J` preserves written spaces
  exactly and tmux pads no captured row, but the real pane corpus shows Claude
  itself writes trailing padding after the input. The joined read now keeps a
  space before an internal row break - the input's own, so a paste that drops
  it is refused - and drops only trailing spaces at the very end of the input,
  the same padding convention `observe_input` and `composer_holds` already
  apply to a single-row composer and to the paste side. The red fixtures were
  recorded against the previous head first (trailing spaces before a newline:
  refused when the paste drops them, submitted when the paste holds them),
  each paired with leading-space coverage on a continuation row, and the full
  guarded_send target plus the real-tmux swallowed-Enter regression pass at the
  repaired head.
- Review round 5 implemented the lead's 4026f393 contract: (1) end-trim the
  joined input only (already done in round 4), (2) refuse a paste ending in
  whitespace with zero Enter because the trimmed comparison cannot prove it,
  and (3) accept the documented residual where composer trailing padding meets
  a clean paste and one Enter is sent. Two new fixtures cover item 2 (paste
  ending in whitespace: zero Enter) and item 3 (composer trailing padding vs
  clean paste: one Enter, labelled as the documented residual). The
  swallowed-Enter regression test's `long_line` was updated to drop the
  incidental trailing space from the repeat unit so the paste does not end in
  whitespace; the test exercises Enter-swallowing retry behavior, not trailing
  whitespace. All 18 wrapped_after_empty fixtures and the full guarded_send
  target (250 tests) pass at the repaired head.

### Links

- Issue: <https://github.com/sympoies/nils-cli/issues/4553>
