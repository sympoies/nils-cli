## 2026-12-18 - Devlog refuses Evidence hidden before a comment closer
<!-- devlog-id: 2026-12-18-issue-4906-hidden-evidence -->

### Result

- Both check and fold refuse a bullet hidden before a comment closes and
  another opens on the same line.

### Why / context

- Rescanning from the start of the line restored text already consumed by the
  first comment.

### Evidence

- The hidden boundary bullet regression test reproduced exit 0 in both commands
  before the fix and verified exit 65 afterward.

### Links

- <https://github.com/sympoies/nils-cli/issues/4906>
