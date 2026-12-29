## 2026-12-29 - Keep machine prompts out of live archive capture
<!-- devlog-id: 2026-12-29-issue-5465-machine-prompts -->

### Result

- Live capture stores no human row for a Claude prompt that starts with machine
  markup, such as a task notification. The answer of that turn is still stored,
  as in import and reconcile.

### Why / context

- Claude Code sends the notification of a finished background task through the
  same hook as a typed prompt. In a first use of the archive, more than half of
  the human rows were such notifications.
- The transcript readers and the session previews had two copies of the markup
  list. They now share one.

### Evidence

- The new test failed for all seven kinds of markup before the change, and
  passes after it. It also checks that a later reconcile run adds no row.

### Links

- <https://github.com/sympoies/nils-cli/issues/5465>
