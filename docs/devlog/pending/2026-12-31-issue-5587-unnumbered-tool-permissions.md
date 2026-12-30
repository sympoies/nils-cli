## 2026-12-31 - Answer unnumbered Claude tool permissions
<!-- devlog-id: 2026-12-31-issue-5587-unnumbered-tool-permissions -->

### Result

- CLI and Console key requests recognize the Claude Code 2.1.354 No/Yes dialog
  under the existing single-key and write-time checks.

### Why / context

- The numbered matcher rejected both selections. Requiring the entire
  unnumbered block and an exact footer prevents a quoted dialog above a
  composer from admitting input.

### Evidence

- The synthetic pane failed for all eight key and selection pairs before the
  change. All 56 focused tests passed afterward, including refusal when the
  pane changes before the next key.

### Links

- <https://github.com/sympoies/nils-cli/issues/5587>

### Follow-ups

- After release, verify acceptance and refusal from a phone-sized Console with
  a disposable session and a harmless tool.
