## 2026-12-23 - Import existing provider transcripts into the conversation archive
<!-- devlog-id: 2026-12-23-issue-4732-archive-import-close-month -->

### Result

- `agent-session archive import` adds missed Claude, Codex and agy turns, and
  `agent-session archive close-month` compresses finished months.

### Why / context

- Ownership comes only from session records, continuity links, clear receipts
  and the history entries of deleted sessions. A transcript whose owners
  disagree on the role, or that several history entries claim, stays unowned.
- An agy turn is keyed by the conversation id and the step index of its input,
  because two turns can have the same prompt. Live agy capture must use the
  same key.
- A fork copies the history of its parent. Codex gives the copied lines the
  time of the fork, and Claude gives them the session id of the fork. The
  importer stores only the own turns of a fork and counts the copied ones.
- `claude --fork-session` marks its copies differently in each version, and not
  at all in the versions from May to July 2026. A row that two conversations
  hold without a mark is counted and stored for neither.

### Evidence

- Synthetic transcripts drive both real commands. The tests cover repeat runs,
  turns that live capture already wrote, a held month lock, injected input and
  a failed compression check.

### Links

- <https://github.com/sympoies/nils-cli/issues/4732>
